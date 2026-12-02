use std::path::Path;
use std::sync::Arc;

use lasso::{Spur, ThreadedRodeo};

pub type Symbol = Spur;

#[derive(Debug, Clone, Default)]
pub struct Interner {
    inner: Arc<ThreadedRodeo>,
}

impl Interner {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(ThreadedRodeo::new()),
        }
    }

    pub fn intern(&self, value: &str) -> Symbol {
        self.inner.get_or_intern(value)
    }

    pub fn intern_path(&self, path: &Path) -> Symbol {
        self.inner.get_or_intern(path.to_string_lossy().as_ref())
    }

    pub fn get(&self, value: &str) -> Option<Symbol> {
        self.inner.get(value)
    }

    pub fn contains(&self, value: &str) -> bool {
        self.inner.contains(value)
    }

    pub fn resolve(&self, symbol: Symbol) -> &str {
        self.inner.resolve(&symbol)
    }

    pub fn try_resolve(&self, symbol: Symbol) -> Option<&str> {
        self.inner.try_resolve(&symbol)
    }

    pub fn len(&self) -> usize {
        self.inner.len()
    }

    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }
}
