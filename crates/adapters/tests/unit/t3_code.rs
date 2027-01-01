    use super::*;

    /// The tables above must stay true when an importer is added: an agent that Armillary reads
    /// itself, and every importer named here, exists; an agent said not to be read has no importer.
    #[test]
    fn the_agent_tables_agree_with_the_importers() {
        let adapters = crate::builtin_adapters();
        let importer = |id: &str| adapters.iter().find(|a| a.id == id).map(|a| !a.history_sources.is_empty());
        for reads in DRIVERS.iter().map(|d| d.1).chain(REGISTRY.iter().map(|r| r.2)) {
            match reads {
                Itself(id) => assert_eq!(importer(id), Some(true), "{id} has an importer"),
                Not(Some(id)) => assert_eq!(importer(id), Some(false), "{id} is listed and has no importer"),
                Not(None) => {}
            }
        }
        // No agent with an importer is taken for one without, under its own id or name.
        for adapter in adapters.iter().filter(|a| !a.history_sources.is_empty()) {
            for (id, name, reads) in REGISTRY.iter().filter(|(_, _, r)| matches!(r, Not(_))) {
                assert!(*id != adapter.id && *name != adapter.name, "{id} is read by {} ({reads:?})", adapter.id);
            }
        }
    }

    #[test]
    fn a_renamed_instance_is_unknown() {
        assert_eq!(registry_agent("devin", "acpRegistry_devin"), Some(Not(Some("devin"))));
        assert_eq!(registry_agent("devin", "acpRegistry_devin_2"), Some(Not(Some("devin"))));
        assert_eq!(registry_agent("devin", "work"), Some(Not(Some("devin"))));
        assert_eq!(registry_agent("devin", "acpRegistry_kimi_code"), None);
        assert_eq!(registry_agent("devin", "acpRegistry_claude"), None);
        assert_eq!(registry_agent("devin", "acpRegistry_my-Claude_2"), None);
        assert_eq!(registry_agent("devin", "acpRegistry_copilot"), None);
        for label in ["grokbuild", "kimicode", "KimiCode2", "factorydroid", "fast-agent", "fast_agent_2"] {
            assert_eq!(registry_agent("devin", &format!("acpRegistry_{label}")), None, "{label}");
        }
        assert_eq!(registry_agent("devin", "acpRegistry_devin_fast_build"), Some(Not(Some("devin"))));
        assert_eq!(registry_agent("grok-build", "acpRegistry_grok_build"), Some(Not(Some("grok-build-cli"))));
        // Every agent under the name it gets by itself.
        for (id, name, reads) in REGISTRY {
            for label in [id.to_string(), name.replace(' ', "_"), format!("{name} 2")] {
                assert_eq!(registry_agent(id, &format!("acpRegistry_{label}")), Some(*reads), "{id} as {label}");
            }
        }
        assert_eq!(registry_agent("something-new", "acpRegistry_something_new"), None);
    }
