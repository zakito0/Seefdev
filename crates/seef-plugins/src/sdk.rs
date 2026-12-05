use wasmtime::{Caller, Linker};

use crate::sandbox::{PluginStoreState, wt_err};

fn read_guest_utf8(caller: &mut Caller<'_, PluginStoreState>, ptr: i32, len: i32) -> Option<String> {
    if ptr < 0 || len < 0 {
        return None;
    }
    let mem = caller.get_export("memory")?.into_memory()?;
    let start = ptr as usize;
    let size = len as usize;
    let data = mem.data(&*caller);
    let slice = data.get(start..start.checked_add(size)?)?;
    String::from_utf8(slice.to_vec()).ok()
}

pub fn register_host_abi(linker: &mut Linker<PluginStoreState>) -> anyhow::Result<()> {
    linker.func_wrap(
        "seef",
        "register_command",
        |mut caller: Caller<'_, PluginStoreState>, ptr: i32, len: i32| -> i32 {
            let Some(cmd_id) = read_guest_utf8(&mut caller, ptr, len) else {
                return -1;
            };
            if cmd_id.trim().is_empty() {
                return -1;
            }
            caller
                .data()
                .pending_commands
                .lock()
                .expect("pending commands lock poisoned")
                .push(cmd_id);
            0
        },
    )
    .map_err(wt_err)?;

    linker.func_wrap(
        "seef",
        "log",
        |mut caller: Caller<'_, PluginStoreState>, ptr: i32, len: i32| -> i32 {
            let Some(msg) = read_guest_utf8(&mut caller, ptr, len) else {
                return -1;
            };
            let plugin_id = caller.data().plugin_id.clone();
            tracing::info!(plugin = %plugin_id, message = %msg, "wasm plugin log");
            caller
                .data()
                .logs
                .lock()
                .expect("plugin logs lock poisoned")
                .push(msg);
            0
        },
    )
    .map_err(wt_err)?;

    Ok(())
}
