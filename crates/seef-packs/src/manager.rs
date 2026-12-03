use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

use anyhow::{Context, bail};
use seef_api::{
    CoreEvent, DynamicLanguageRegistration, DynamicLspRegistration, EventBus, LanguagePackInfo,
    LanguagePackManifest, LanguagePackProvider, LanguagePacksConfig, PackInstallState, ToastLevel,
    platform,
};

use crate::builtins::curated_starter_packs;
use crate::installer::{
    HttpFetcher, UreqFetcher, atomic_write_file, download_verified, extract_gz_file_safe,
    extract_tar_gz_safe, extract_zip_safe, install_mason_binary_to_dir,
};
use crate::manifest::{load_manifests_from_dir, normalize_extensions, save_manifest_to_dir};
use crate::mason::{
    MasonRegistryIndex, MasonTargetPlatform, parse_registry_zip_bytes, resolve_github_asset_url,
};

pub type PackActivatedCallback =
    Arc<dyn Fn(Option<DynamicLanguageRegistration>, Option<DynamicLspRegistration>, PathBuf) + Send + Sync>;
pub type PackRemovedCallback = Arc<dyn Fn(&str) + Send + Sync>;

#[derive(Debug, Clone)]
struct PackRecord {
    manifest: LanguagePackManifest,
    description: String,
    version: Option<String>,
    state: PackInstallState,
    is_builtin_syntax: bool,
    is_starter_pack: bool,
    status_message: Option<String>,
}

impl PackRecord {
    fn to_info(&self) -> LanguagePackInfo {
        let has_syntax_grammar = self.is_builtin_syntax
            || self.manifest.syntax.as_ref().is_some_and(|s| {
                s.grammar_wasm_url.is_some()
                    || s.highlights_query.is_some()
                    || s.grammar_source.is_some()
            });
        LanguagePackInfo {
            id: self.manifest.language.id.clone(),
            name: self.manifest.language.name.clone(),
            description: self.description.clone(),
            version: self.version.clone(),
            extensions: self.manifest.language.extensions.clone(),
            state: self.state,
            has_syntax_grammar,
            has_lsp: self.manifest.lsp.is_some(),
            mason_package: self
                .manifest
                .lsp
                .as_ref()
                .and_then(|l| l.mason_package.clone()),
            status_message: self.status_message.clone(),
        }
    }

    fn build_registrations(
        &self,
        wasm_bytes: Option<Vec<u8>>,
    ) -> (
        Option<DynamicLanguageRegistration>,
        Option<DynamicLspRegistration>,
    ) {
        let lang_reg = if !self.is_builtin_syntax
            || wasm_bytes.is_some()
            || self
                .manifest
                .syntax
                .as_ref()
                .and_then(|s| s.highlights_query.as_ref())
                .is_some()
        {
            Some(DynamicLanguageRegistration {
                language_id: self.manifest.language.id.clone(),
                extensions: self.manifest.language.extensions.clone(),
                wasm_bytes,
                highlights_scm: self
                    .manifest
                    .syntax
                    .as_ref()
                    .and_then(|s| s.highlights_query.clone()),
            })
        } else {
            None
        };

        let lsp_reg = self
            .manifest
            .lsp
            .as_ref()
            .map(|lsp| DynamicLspRegistration {
                language_id: self.manifest.language.id.clone(),
                extensions: self.manifest.language.extensions.clone(),
                program: lsp.command.clone(),
                args: lsp.args.clone(),
                idle_timeout_secs: lsp.idle_timeout_secs,
            });

        (lang_reg, lsp_reg)
    }
}

struct ManagerInner {
    data_dir: PathBuf,
    mason_packages_dir: PathBuf,
    mason_bin_dir: PathBuf,
    cache_dir: PathBuf,
    config: LanguagePacksConfig,
    runtime: tokio::runtime::Handle,
    event_bus: Arc<dyn EventBus>,
    fetcher: Arc<dyn HttpFetcher>,
    path_override: RwLock<Option<OsString>>,
    in_flight: Mutex<HashSet<String>>,
    packs: RwLock<HashMap<String, PackRecord>>,
    registry_index: RwLock<Option<MasonRegistryIndex>>,
    on_activated: RwLock<Option<PackActivatedCallback>>,
    on_removed: RwLock<Option<PackRemovedCallback>>,
}

impl ManagerInner {
    fn get_path_env(&self) -> Option<OsString> {
        let guard = self
            .path_override
            .read()
            .expect("path_override lock poisoned");
        match guard.as_ref() {
            Some(override_val) => Some(override_val.clone()),
            None => std::env::var_os("PATH"),
        }
    }

    fn invoke_activated(
        &self,
        lang: Option<DynamicLanguageRegistration>,
        lsp: Option<DynamicLspRegistration>,
    ) {
        let cb = self
            .on_activated
            .read()
            .expect("on_activated lock poisoned")
            .clone();
        if let Some(cb) = cb {
            cb(lang, lsp, self.mason_bin_dir.clone());
        }
    }

    fn invoke_removed(&self, pack_id: &str) {
        let cb = self
            .on_removed
            .read()
            .expect("on_removed lock poisoned")
            .clone();
        if let Some(cb) = cb {
            cb(pack_id);
        }
    }
}

struct InFlightGuard {
    inner: Arc<ManagerInner>,
    pack_id: String,
}

impl Drop for InFlightGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.in_flight.lock() {
            guard.remove(&self.pack_id);
        }
    }
}

pub struct LanguagePackManager {
    inner: Arc<ManagerInner>,
}

impl LanguagePackManager {
    pub fn new_lazy(
        data_dir: PathBuf,
        mason_bin_dir: PathBuf,
        cache_dir: PathBuf,
        config: LanguagePacksConfig,
        runtime: tokio::runtime::Handle,
        event_bus: Arc<dyn EventBus>,
    ) -> Self {
        Self::new_lazy_with_fetcher(
            data_dir,
            mason_bin_dir,
            cache_dir,
            config,
            runtime,
            event_bus,
            Arc::new(UreqFetcher::new()),
        )
    }

    pub fn new_lazy_with_fetcher(
        data_dir: PathBuf,
        mason_bin_dir: PathBuf,
        cache_dir: PathBuf,
        config: LanguagePacksConfig,
        runtime: tokio::runtime::Handle,
        event_bus: Arc<dyn EventBus>,
        fetcher: Arc<dyn HttpFetcher>,
    ) -> Self {
        let mason_packages_dir = mason_bin_dir
            .parent()
            .unwrap_or(&data_dir)
            .join("packages");

        let mut packs = HashMap::new();
        for starter in curated_starter_packs() {
            let state = if starter.is_builtin_syntax {
                PackInstallState::Builtin
            } else {
                PackInstallState::Available
            };
            packs.insert(
                starter.manifest.language.id.clone(),
                PackRecord {
                    manifest: starter.manifest,
                    description: starter.description,
                    version: None,
                    state,
                    is_builtin_syntax: starter.is_builtin_syntax,
                    is_starter_pack: true,
                    status_message: None,
                },
            );
        }

        let cache_file = cache_dir.join("registry.json");
        let cached_registry = if cache_file.is_file() {
            match MasonRegistryIndex::load_cache(&cache_file) {
                Ok(idx) => Some(idx),
                Err(err) => {
                    tracing::warn!(
                        path = %cache_file.display(),
                        error = %err,
                        "Ignoring unreadable Mason registry cache"
                    );
                    None
                }
            }
        } else {
            None
        };

        if let Ok(disk_manifests) = load_manifests_from_dir(&data_dir) {
            for (_path, manifest) in disk_manifests {
                let id = manifest.language.id.clone();
                if let Some(existing) = packs.get_mut(&id) {
                    existing.manifest = manifest;
                    existing.state = PackInstallState::Installed;
                    existing.status_message = None;
                } else {
                    let desc = format!("{} language pack", manifest.language.name);
                    packs.insert(
                        id,
                        PackRecord {
                            manifest,
                            description: desc,
                            version: None,
                            state: PackInstallState::Installed,
                            is_builtin_syntax: false,
                            is_starter_pack: false,
                            status_message: None,
                        },
                    );
                }
            }
        }

        if let Some(ref idx) = cached_registry {
            for record in packs.values_mut() {
                if let Some(pkg_name) = record
                    .manifest
                    .lsp
                    .as_ref()
                    .and_then(|l| l.mason_package.as_deref())
                    && let Some(spec) = idx.get(pkg_name)
                {
                    record.version = extract_purl_version(&spec.source.id);
                }
            }
        }

        Self {
            inner: Arc::new(ManagerInner {
                data_dir,
                mason_packages_dir,
                mason_bin_dir,
                cache_dir,
                config,
                runtime,
                event_bus,
                fetcher,
                path_override: RwLock::new(None),
                in_flight: Mutex::new(HashSet::new()),
                packs: RwLock::new(packs),
                registry_index: RwLock::new(cached_registry),
                on_activated: RwLock::new(None),
                on_removed: RwLock::new(None),
            }),
        }
    }

    pub fn set_callbacks(
        &self,
        on_activated: PackActivatedCallback,
        on_removed: PackRemovedCallback,
    ) {
        *self
            .inner
            .on_activated
            .write()
            .expect("on_activated lock poisoned") = Some(on_activated);
        *self
            .inner
            .on_removed
            .write()
            .expect("on_removed lock poisoned") = Some(on_removed);
    }

    pub fn set_path_override(&self, path_override: Option<OsString>) {
        *self
            .inner
            .path_override
            .write()
            .expect("path_override lock poisoned") = path_override;
    }

    pub fn mason_bin_dir(&self) -> &Path {
        &self.inner.mason_bin_dir
    }

    pub fn activate_installed_packs(&self) {
        let active_records: Vec<PackRecord> = {
            let guard = self.inner.packs.read().expect("packs lock poisoned");
            guard
                .values()
                .filter(|r| {
                    matches!(
                        r.state,
                        PackInstallState::Installed | PackInstallState::UpdateAvailable
                    )
                })
                .cloned()
                .collect()
        };

        for record in active_records {
            let wasm_path = self
                .inner
                .data_dir
                .join(&record.manifest.language.id)
                .join("grammar.wasm");
            let wasm_bytes = if wasm_path.is_file() {
                std::fs::read(&wasm_path).ok()
            } else {
                None
            };
            let (lang_reg, lsp_reg) = record.build_registrations(wasm_bytes);
            if lang_reg.is_some() || lsp_reg.is_some() {
                self.inner.invoke_activated(lang_reg, lsp_reg);
            }
        }
    }
}

impl LanguagePackProvider for LanguagePackManager {
    fn list_packs(&self) -> Vec<LanguagePackInfo> {
        let guard = self.inner.packs.read().expect("packs lock poisoned");
        let mut items: Vec<LanguagePackInfo> = guard.values().map(PackRecord::to_info).collect();
        items.sort_by(|a, b| a.id.cmp(&b.id));
        items
    }

    fn pack_for_path(&self, path: &Path) -> Option<LanguagePackInfo> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())?
            .trim()
            .trim_start_matches('.')
            .to_ascii_lowercase();
        if ext.is_empty() {
            return None;
        }

        let guard = self.inner.packs.read().expect("packs lock poisoned");
        find_matching_pack_id(&guard, &ext).and_then(|id| guard.get(&id).map(PackRecord::to_info))
    }

    fn ensure_pack_for_path(&self, path: &Path) -> anyhow::Result<bool> {
        if !self.inner.config.auto_install || self.inner.config.offline_mode {
            return Ok(false);
        }

        let Some(raw_ext) = path.extension().and_then(|e| e.to_str()) else {
            return Ok(false);
        };
        let ext = raw_ext.trim().trim_start_matches('.').to_ascii_lowercase();
        if ext.is_empty() {
            return Ok(false);
        }

        let pack_id = {
            let mut in_flight = self
                .inner
                .in_flight
                .lock()
                .expect("in_flight lock poisoned");

            let matched_id = {
                let packs_read = self.inner.packs.read().expect("packs lock poisoned");
                let Some(id) = find_matching_pack_id(&packs_read, &ext) else {
                    return Ok(false);
                };
                let Some(record) = packs_read.get(&id) else {
                    return Ok(false);
                };
                if in_flight.contains(&id) {
                    return Ok(false);
                }
                if record.state != PackInstallState::Available {
                    return Ok(false);
                }
                id
            };

            in_flight.insert(matched_id.clone());
            {
                let mut packs_write = self.inner.packs.write().expect("packs lock poisoned");
                if let Some(record) = packs_write.get_mut(&matched_id) {
                    record.state = PackInstallState::Installing;
                    record.status_message = None;
                }
            }
            matched_id
        };

        self.inner
            .event_bus
            .publish(CoreEvent::LanguagePackStatusChanged {
                pack_id: pack_id.clone(),
                state: PackInstallState::Installing,
                message: None,
            });

        let guard = InFlightGuard {
            inner: Arc::clone(&self.inner),
            pack_id: pack_id.clone(),
        };
        let inner = Arc::clone(&self.inner);
        self.inner.runtime.spawn_blocking(move || {
            let _in_flight_guard = guard;
            if let Err(err) = run_install_or_update(&inner, &pack_id, false) {
                tracing::warn!(pack_id = %pack_id, error = %err, "Background language pack auto-install failed");
            }
        });

        Ok(true)
    }

    fn install_pack(&self, pack_id: &str) -> anyhow::Result<LanguagePackInfo> {
        install_or_update_sync(&self.inner, pack_id, false)
    }

    fn update_pack(&self, pack_id: &str) -> anyhow::Result<LanguagePackInfo> {
        install_or_update_sync(&self.inner, pack_id, true)
    }

    fn uninstall_pack(&self, pack_id: &str) -> anyhow::Result<()> {
        let (is_starter, is_builtin_syntax, mason_pkg, lsp_cmd) = {
            let mut in_flight = self
                .inner
                .in_flight
                .lock()
                .expect("in_flight lock poisoned");
            let details = {
                let packs_read = self.inner.packs.read().expect("packs lock poisoned");
                let record = packs_read
                    .get(pack_id)
                    .with_context(|| format!("unknown language pack '{}'", pack_id))?;
                (
                    record.is_starter_pack,
                    record.is_builtin_syntax,
                    record
                        .manifest
                        .lsp
                        .as_ref()
                        .and_then(|l| l.mason_package.clone()),
                    record.manifest.lsp.as_ref().map(|l| l.command.clone()),
                )
            };

            if !in_flight.insert(pack_id.to_string()) {
                bail!(
                    "language pack '{}' already has an operation in progress",
                    pack_id
                );
            }
            details
        };

        let _guard = InFlightGuard {
            inner: Arc::clone(&self.inner),
            pack_id: pack_id.to_string(),
        };

        let pack_dir = self.inner.data_dir.join(pack_id);
        if pack_dir.exists() {
            std::fs::remove_dir_all(&pack_dir).with_context(|| {
                format!("failed to remove language pack dir {}", pack_dir.display())
            })?;
        }

        let shared_mason_in_use = if let Some(ref pkg) = mason_pkg {
            let packs_read = self.inner.packs.read().expect("packs lock poisoned");
            packs_read.iter().any(|(other_id, rec)| {
                other_id != pack_id
                    && matches!(
                        rec.state,
                        PackInstallState::Installed | PackInstallState::UpdateAvailable
                    )
                    && rec
                        .manifest
                        .lsp
                        .as_ref()
                        .and_then(|l| l.mason_package.as_deref())
                        == Some(pkg.as_str())
            })
        } else {
            false
        };

        if !shared_mason_in_use {
            if let Some(ref pkg) = mason_pkg {
                let pkg_dir = self.inner.mason_packages_dir.join(pkg);
                if pkg_dir.exists() {
                    let _ = std::fs::remove_dir_all(&pkg_dir);
                }
            }
            if let Some(ref cmd) = lsp_cmd {
                remove_mason_bin_entries(&self.inner.mason_bin_dir, cmd);
            }
        }

        let reset_state = if is_builtin_syntax {
            PackInstallState::Builtin
        } else {
            PackInstallState::Available
        };

        {
            let mut packs_write = self.inner.packs.write().expect("packs lock poisoned");
            if is_starter {
                if let Some(record) = packs_write.get_mut(pack_id) {
                    record.state = reset_state;
                    record.status_message = None;
                }
            } else {
                packs_write.remove(pack_id);
            }
        }

        self.inner.invoke_removed(pack_id);
        self.inner
            .event_bus
            .publish(CoreEvent::LanguagePackStatusChanged {
                pack_id: pack_id.to_string(),
                state: reset_state,
                message: None,
            });

        Ok(())
    }

    fn refresh_registry(&self) -> anyhow::Result<usize> {
        if self.inner.config.offline_mode {
            bail!("offline mode is enabled; cannot refresh Mason registry");
        }

        let index = fetch_and_cache_registry(&self.inner)?;
        let count = index.len();

        {
            let mut reg_guard = self
                .inner
                .registry_index
                .write()
                .expect("registry_index lock poisoned");
            *reg_guard = Some(index.clone());
        }

        {
            let mut packs_write = self.inner.packs.write().expect("packs lock poisoned");
            for record in packs_write.values_mut() {
                if let Some(pkg_name) = record
                    .manifest
                    .lsp
                    .as_ref()
                    .and_then(|l| l.mason_package.as_deref())
                    && let Some(spec) = index.get(pkg_name)
                {
                    let remote_version = extract_purl_version(&spec.source.id);
                    if record.state == PackInstallState::Installed
                        && let Some(ref remote_ver) = remote_version
                        && record.version.as_deref() != Some(remote_ver.as_str())
                    {
                        record.state = PackInstallState::UpdateAvailable;
                    }
                    if record.state != PackInstallState::Installed {
                        record.version = remote_version;
                    }
                }
            }
        }

        Ok(count)
    }

    fn is_offline_mode(&self) -> bool {
        self.inner.config.offline_mode
    }
}

fn install_or_update_sync(
    inner: &Arc<ManagerInner>,
    pack_id: &str,
    is_update: bool,
) -> anyhow::Result<LanguagePackInfo> {
    if inner.config.offline_mode {
        bail!(
            "offline mode is enabled; cannot {} language pack '{}'",
            if is_update { "update" } else { "install" },
            pack_id
        );
    }

    {
        let mut in_flight = inner.in_flight.lock().expect("in_flight lock poisoned");
        {
            let packs_read = inner.packs.read().expect("packs lock poisoned");
            if !packs_read.contains_key(pack_id) {
                bail!("unknown language pack '{}'", pack_id);
            }
        }
        if !in_flight.insert(pack_id.to_string()) {
            bail!(
                "language pack '{}' already has an operation in progress",
                pack_id
            );
        }
        let mut packs_write = inner.packs.write().expect("packs lock poisoned");
        if let Some(record) = packs_write.get_mut(pack_id) {
            record.state = PackInstallState::Installing;
            record.status_message = None;
        }
    }

    let _guard = InFlightGuard {
        inner: Arc::clone(inner),
        pack_id: pack_id.to_string(),
    };

    inner
        .event_bus
        .publish(CoreEvent::LanguagePackStatusChanged {
            pack_id: pack_id.to_string(),
            state: PackInstallState::Installing,
            message: None,
        });

    run_install_or_update(inner, pack_id, is_update)
}

fn run_install_or_update(
    inner: &Arc<ManagerInner>,
    pack_id: &str,
    is_update: bool,
) -> anyhow::Result<LanguagePackInfo> {
    let record_snapshot = {
        let packs_read = inner.packs.read().expect("packs lock poisoned");
        packs_read
            .get(pack_id)
            .cloned()
            .with_context(|| format!("unknown language pack '{}'", pack_id))?
    };

    match execute_install_steps(inner, &record_snapshot, is_update) {
        Ok((wasm_bytes, installed_version)) => {
            let (info, lang_reg, lsp_reg) = {
                let mut packs_write = inner.packs.write().expect("packs lock poisoned");
                let record = packs_write
                    .get_mut(pack_id)
                    .with_context(|| format!("unknown language pack '{}'", pack_id))?;
                record.state = PackInstallState::Installed;
                record.status_message = None;
                if installed_version.is_some() {
                    record.version = installed_version;
                }
                let (lang_reg, lsp_reg) = record.build_registrations(wasm_bytes);
                (record.to_info(), lang_reg, lsp_reg)
            };

            if lang_reg.is_some() || lsp_reg.is_some() {
                inner.invoke_activated(lang_reg, lsp_reg);
            }

            inner
                .event_bus
                .publish(CoreEvent::LanguagePackStatusChanged {
                    pack_id: pack_id.to_string(),
                    state: PackInstallState::Installed,
                    message: None,
                });
            inner.event_bus.publish(CoreEvent::NotificationToast {
                level: ToastLevel::Info,
                message: format!("Language pack '{}' is ready", info.name),
            });

            Ok(info)
        }
        Err(err) => {
            let msg = err.to_string();
            {
                let mut packs_write = inner.packs.write().expect("packs lock poisoned");
                if let Some(record) = packs_write.get_mut(pack_id) {
                    record.state = PackInstallState::Failed;
                    record.status_message = Some(msg.clone());
                }
            }

            inner
                .event_bus
                .publish(CoreEvent::LanguagePackStatusChanged {
                    pack_id: pack_id.to_string(),
                    state: PackInstallState::Failed,
                    message: Some(msg),
                });

            Err(err)
        }
    }
}

fn execute_install_steps(
    inner: &Arc<ManagerInner>,
    record: &PackRecord,
    is_update: bool,
) -> anyhow::Result<(Option<Vec<u8>>, Option<String>)> {
    let mut manifest = record.manifest.clone();
    manifest.language.extensions = normalize_extensions(&manifest.language.extensions)?;
    let pack_id = &manifest.language.id;

    // 1. Download and verify optional Tree-sitter .wasm grammar into memory before writing disk state.
    let downloaded_wasm: Option<Vec<u8>> = if let Some(syntax) = &manifest.syntax
        && let Some(wasm_url) = &syntax.grammar_wasm_url
    {
        let bytes =
            download_verified(&*inner.fetcher, wasm_url, syntax.grammar_sha256.as_deref())?;
        Some(bytes)
    } else {
        None
    };

    // 2. Resolve LSP executable: check local PATH first, then Mason registry if needed.
    let mut resolved_version: Option<String> = None;
    if let Some(lsp) = &manifest.lsp {
        let path_env = inner.get_path_env();
        let on_local_path =
            platform::find_executable_in_paths(&lsp.command, path_env.as_deref()).is_some();

        let in_mason_bin = !is_update
            && platform::find_executable_in_paths(
                &lsp.command,
                Some(inner.mason_bin_dir.as_os_str()),
            )
            .is_some();

        if !on_local_path && !in_mason_bin {
            let mason_pkg = lsp.mason_package.as_deref().with_context(|| {
                format!(
                    "language server '{}' is not on PATH and no Mason package is configured for '{}'",
                    lsp.command, pack_id
                )
            })?;

            let spec = lookup_or_fetch_mason_package(inner, mason_pkg)?;
            resolved_version = extract_purl_version(&spec.source.id);

            let platform_target = MasonTargetPlatform::current()
                .context("current OS/architecture is not supported for Mason binary downloads")?;

            let (asset_url, bin_hint) = resolve_github_asset_url(&spec, platform_target)
                .with_context(|| {
                    format!(
                        "Language server '{}' ({}) is not on PATH and Mason package '{}' ({}) has no prebuilt GitHub release asset for this platform. Please install '{}' manually and ensure it is on PATH.",
                        lsp.command, pack_id, spec.name, spec.source.id, lsp.command
                    )
                })?;

            let asset_bytes = download_verified(&*inner.fetcher, &asset_url, None)?;
            let pkg_dir = inner.mason_packages_dir.join(mason_pkg);
            extract_mason_asset(&asset_bytes, &asset_url, &pkg_dir, bin_hint.as_deref(), &lsp.command)?;
            install_mason_binary_to_dir(
                &pkg_dir,
                bin_hint.as_deref(),
                &lsp.command,
                &inner.mason_bin_dir,
            )?;
        }
    }

    // 3. Persist grammar.wasm (if downloaded) and language.toml atomically.
    let pack_dir = inner.data_dir.join(pack_id);
    let wasm_path = pack_dir.join("grammar.wasm");
    if let Some(ref wasm_bytes) = downloaded_wasm {
        std::fs::create_dir_all(&pack_dir)
            .with_context(|| format!("failed to create pack dir {}", pack_dir.display()))?;
        atomic_write_file(&wasm_path, wasm_bytes)?;
    }

    save_manifest_to_dir(&inner.data_dir, &manifest)?;

    let final_wasm_bytes = if downloaded_wasm.is_some() {
        downloaded_wasm
    } else if wasm_path.is_file() {
        std::fs::read(&wasm_path).ok()
    } else {
        None
    };

    Ok((final_wasm_bytes, resolved_version))
}

fn lookup_or_fetch_mason_package(
    inner: &Arc<ManagerInner>,
    mason_pkg: &str,
) -> anyhow::Result<crate::mason::MasonPackageSpec> {
    {
        let reg_read = inner
            .registry_index
            .read()
            .expect("registry_index lock poisoned");
        if let Some(ref index) = *reg_read
            && let Some(spec) = index.get(mason_pkg)
        {
            return Ok(spec.clone());
        }
    }

    let index = fetch_and_cache_registry(inner)?;
    let spec = index
        .get(mason_pkg)
        .cloned()
        .with_context(|| format!("Mason package '{}' not found in registry", mason_pkg))?;

    {
        let mut reg_write = inner
            .registry_index
            .write()
            .expect("registry_index lock poisoned");
        *reg_write = Some(index);
    }

    Ok(spec)
}

fn fetch_and_cache_registry(inner: &Arc<ManagerInner>) -> anyhow::Result<MasonRegistryIndex> {
    let zip_bytes = download_verified(&*inner.fetcher, &inner.config.registry_url, None)?;
    let index = parse_registry_zip_bytes(&zip_bytes)?;
    let cache_path = inner.cache_dir.join("registry.json");
    if let Err(err) = index.save_cache(&cache_path) {
        tracing::warn!(
            path = %cache_path.display(),
            error = %err,
            "Failed to persist Mason registry cache"
        );
    }
    Ok(index)
}

fn extract_mason_asset(
    bytes: &[u8],
    asset_url: &str,
    pkg_dir: &Path,
    bin_hint: Option<&str>,
    command: &str,
) -> anyhow::Result<()> {
    let url_no_query = asset_url.split(['?', '#']).next().unwrap_or(asset_url);
    let lower = url_no_query.to_ascii_lowercase();

    if lower.ends_with(".zip") {
        extract_zip_safe(bytes, pkg_dir)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        extract_tar_gz_safe(bytes, pkg_dir)
    } else if lower.ends_with(".gz") {
        let filename = bin_hint
            .and_then(|b| Path::new(b).file_name().and_then(|n| n.to_str()))
            .unwrap_or(command);
        std::fs::create_dir_all(pkg_dir)
            .with_context(|| format!("failed to create Mason package dir {}", pkg_dir.display()))?;
        extract_gz_file_safe(bytes, &pkg_dir.join(filename))
    } else {
        let filename = bin_hint
            .and_then(|b| Path::new(b).file_name().and_then(|n| n.to_str()))
            .unwrap_or(command);
        std::fs::create_dir_all(pkg_dir)
            .with_context(|| format!("failed to create Mason package dir {}", pkg_dir.display()))?;
        atomic_write_file(&pkg_dir.join(filename), bytes)
    }
}

fn remove_mason_bin_entries(mason_bin_dir: &Path, command: &str) {
    let base = Path::new(command)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(command);
    for candidate in [
        base.to_string(),
        format!("{base}.exe"),
        format!("{base}.cmd"),
        format!("{base}.bat"),
        format!("{base}.com"),
    ] {
        let path = mason_bin_dir.join(candidate);
        if path.is_file() {
            let _ = std::fs::remove_file(path);
        }
    }
}

fn find_matching_pack_id(packs: &HashMap<String, PackRecord>, ext: &str) -> Option<String> {
    let mut matches: Vec<&str> = packs
        .iter()
        .filter(|(_, rec)| rec.manifest.language.extensions.iter().any(|e| e == ext))
        .map(|(id, _)| id.as_str())
        .collect();
    matches.sort_unstable();
    matches.first().map(|s| (*s).to_string())
}

fn extract_purl_version(purl: &str) -> Option<String> {
    let without_query = purl.split(['?', '#']).next()?;
    let (_, version) = without_query.split_once('@')?;
    if version.is_empty() {
        None
    } else {
        Some(version.to_string())
    }
}
