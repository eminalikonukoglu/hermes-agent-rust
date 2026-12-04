//! Tool kayıt defteri: isim → tool eşlemesi ve deterministik tanım üretimi.
//!
//! Parity: `tools/registry.py` (kayıt bütünlüğü). Phase 1'de yalnızca statik
//! kayıt desteklenir; MCP/plugin dinamik kayıt (scope tablosu) Phase 2'dir.

use std::collections::BTreeMap;
use std::sync::{Arc, RwLock, RwLockReadGuard, RwLockWriteGuard};

use hermes_core::{Tool, ToolDefinition};

/// Kayıt hataları.
#[derive(Debug, thiserror::Error)]
pub enum RegistrationError {
    /// Aynı ada sahip bir tool zaten kayıtlı (çakışma sessizce ezilmez).
    #[error("tool zaten kayıtlı: '{0}'")]
    Duplicate(String),
}

/// Statik tool kayıt defteri.
///
/// İç yapı `BTreeMap`'tir: `definitions()` çıktısı isme göre deterministik
/// sıralanır (prompt cache yüzeyi kararlılığı — docs/05 §4).
pub struct ToolRegistry {
    tools: RwLock<BTreeMap<String, Arc<dyn Tool>>>,
}

impl Default for ToolRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for ToolRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolRegistry")
            .field("tools", &self.names())
            .finish()
    }
}

impl ToolRegistry {
    /// Boş kayıt defteri.
    pub fn new() -> Self {
        Self {
            tools: RwLock::new(BTreeMap::new()),
        }
    }

    /// Tool'u kaydeder. Aynı isim ikinci kez kaydedilirse hata döner;
    /// çakışma `RegistrationError::Duplicate` ile reddedilir — sessiz ezme yoktur.
    pub fn register(&self, tool: Arc<dyn Tool>) -> Result<(), RegistrationError> {
        let name = tool.definition().name.clone();
        let mut guard = self.write_guard();
        if guard.contains_key(name.as_str()) {
            return Err(RegistrationError::Duplicate(name));
        }
        guard.insert(name, tool);
        Ok(())
    }

    /// Ada göre arama.
    pub fn get(&self, name: &str) -> Option<Arc<dyn Tool>> {
        self.read_guard().get(name).cloned()
    }

    /// Kayıtlı tüm tanımlar, isme göre sıralı (deterministik yüzey).
    pub fn definitions(&self) -> Vec<ToolDefinition> {
        self.read_guard()
            .values()
            .map(|tool| tool.definition().clone())
            .collect()
    }

    /// Kayıtlı tool adları, sıralı.
    pub fn names(&self) -> Vec<String> {
        self.read_guard().keys().cloned().collect()
    }

    /// Kayıtlı tool sayısı.
    pub fn len(&self) -> usize {
        self.read_guard().len()
    }

    /// Kayıt defteri boş mu?
    pub fn is_empty(&self) -> bool {
        self.read_guard().is_empty()
    }

    fn read_guard(&self) -> RwLockReadGuard<'_, BTreeMap<String, Arc<dyn Tool>>> {
        match self.tools.read() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn write_guard(&self) -> RwLockWriteGuard<'_, BTreeMap<String, Arc<dyn Tool>>> {
        match self.tools.write() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::must;
    use hermes_core::{RiskClass, ToolCategory, ToolDefinition, ToolExecContext, ToolOutput};
    use serde_json::json;
    use std::time::Duration;

    /// Sabit metin döndüren sahte tool.
    struct Stub {
        def: ToolDefinition,
    }

    impl Stub {
        fn new(name: &str) -> Self {
            Self {
                def: ToolDefinition {
                    name: name.to_owned(),
                    description: "stub".to_owned(),
                    parameters: json!({"type": "object"}),
                    category: ToolCategory::System,
                    risk: RiskClass::ReadOnly,
                    read_only: true,
                    max_result_chars: 100,
                    default_timeout: Some(Duration::from_secs(5)),
                },
            }
        }
    }

    #[async_trait::async_trait]
    impl Tool for Stub {
        fn definition(&self) -> &ToolDefinition {
            &self.def
        }

        async fn call(
            &self,
            _call: &hermes_core::ToolCall,
            _ctx: &ToolExecContext,
        ) -> anyhow::Result<ToolOutput> {
            Ok(ToolOutput::ok_text(format!("{} çıktısı", self.def.name)))
        }
    }

    #[test]
    fn register_get_and_duplicate_rejection() {
        let registry = ToolRegistry::new();
        must(registry.register(Arc::new(Stub::new("a"))));
        must(registry.register(Arc::new(Stub::new("b"))));

        assert!(registry.get("a").is_some());
        assert!(registry.get("missing").is_none());
        assert_eq!(registry.len(), 2);

        let err = registry.register(Arc::new(Stub::new("a")));
        match err {
            Err(RegistrationError::Duplicate(name)) => assert_eq!(name, "a"),
            other => panic!("Duplicate bekleniyordu, geldi: {other:?}"),
        }
    }

    #[test]
    fn definitions_are_deterministically_sorted() {
        let registry = ToolRegistry::new();
        for name in ["zulu", "alpha", "mike"] {
            must(registry.register(Arc::new(Stub::new(name))));
        }
        assert_eq!(registry.names(), vec!["alpha", "mike", "zulu"]);
        let defs = registry.definitions();
        let names: Vec<String> = defs.iter().map(|d| d.name.clone()).collect();
        assert_eq!(names, vec!["alpha", "mike", "zulu"]);
    }

    #[test]
    fn empty_registry_reports_empty() {
        let registry = ToolRegistry::new();
        assert!(registry.is_empty());
        assert!(registry.definitions().is_empty());
    }
}
