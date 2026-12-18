//! This plugin can be used to filter a graph by a specific version.
//!
//! It reads the requested version from the parameters value at key "version".
//! If present, the returned graph is trimmed to the requested release and its
//! direct update candidates: its DAG children and the targets of conditional
//! edges originating from it. If the version is absent, the graph passes
//! through unchanged. If the version is present but not found in the graph,
//! an emptied graph is returned and the `version_filter_not_found_total`
//! metric is incremented. The exact user-facing contract is documented on the
//! `version` query parameter in `policy-engine/src/openapiv3.json`.

use crate as cincinnati;

use self::cincinnati::plugins::prelude::*;
use self::cincinnati::plugins::prelude_plugin_impl::*;

use commons::GraphError;
use lazy_static::lazy_static;
use prometheus::Counter;

/// Regex for version parameter validation. The version must be in the
/// post-`arch-filter` form (no build metadata suffix).
static VERSION_VALIDATION_REGEX_STR: &str =
    r"^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z-]+(\.[0-9A-Za-z-]+)*)?$";

lazy_static! {
    static ref VERSION_VALIDATION_REGEX_RE: regex::Regex =
        regex::Regex::new(VERSION_VALIDATION_REGEX_STR).expect("could not create regex");
}

#[derive(CustomDebug, Clone)]
pub struct VersionFilterPlugin {
    /// The optional metric for counting requests whose version was not found
    #[debug(skip)]
    pub not_found_total: Counter,
}

#[derive(CustomDebug, Clone, Deserialize, SmartDefault)]
#[serde(default)]
pub struct VersionFilterSettings {}

impl PluginSettings for VersionFilterSettings {
    fn build_plugin(&self, registry: Option<&prometheus::Registry>) -> Fallible<BoxedPlugin> {
        let plugin = VersionFilterPlugin::try_new(registry)?;
        Ok(new_plugin!(InternalPluginWrapper(plugin)))
    }
}

impl VersionFilterPlugin {
    /// Plugin name, for configuration.
    pub const PLUGIN_NAME: &'static str = "version-filter";

    /// Validate plugin configuration and fill in defaults.
    pub fn deserialize_config(cfg: toml::Value) -> Fallible<Box<dyn PluginSettings>> {
        let settings: VersionFilterSettings = cfg.try_into()?;

        Ok(Box::new(settings))
    }

    fn try_new(prometheus_registry: Option<&prometheus::Registry>) -> Fallible<Self> {
        let not_found_total = Counter::new(
            "version_filter_not_found_total",
            "Total number of requests where the requested version was not found in the graph",
        )?;

        if let Some(registry) = &prometheus_registry {
            registry.register(Box::new(not_found_total.clone()))?;
        }

        Ok(Self { not_found_total })
    }
}

#[async_trait]
impl InternalPlugin for VersionFilterPlugin {
    const PLUGIN_NAME: &'static str = Self::PLUGIN_NAME;

    async fn run_internal(&self, internal_io: InternalIO) -> Fallible<InternalIO> {
        let version = match internal_io.parameters.get("version") {
            Some(version) => version.clone(),
            None => return Ok(internal_io),
        };

        if !VERSION_VALIDATION_REGEX_RE.is_match(&version) {
            return Err(GraphError::InvalidParams(format!(
                "version '{}' does not match regex '{}'",
                version, VERSION_VALIDATION_REGEX_STR
            ))
            .into());
        }

        // Matching and trimming is implemented in the next step; valid input
        // passes through unchanged for now.
        Ok(internal_io)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate as cincinnati;
    use cincinnati::testing::generate_custom_graph;
    use cincinnati::MapImpl;
    use commons::testing::init_runtime;

    #[test]
    fn omitted_version_param_passes_graph_through() {
        let runtime = init_runtime().unwrap();

        let metadata: Vec<(usize, MapImpl<String, String>)> = [
            (0, [].iter().cloned().collect()),
            (1, [].iter().cloned().collect()),
        ]
        .to_vec();
        let input_graph = generate_custom_graph("image", metadata, Some(vec![(0, 1)]));

        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let future_processed_graph = plugin.run_internal(InternalIO {
            graph: input_graph.clone(),
            parameters: Default::default(),
        });

        let processed_graph = runtime.block_on(future_processed_graph).unwrap().graph;
        assert_eq!(input_graph, processed_graph);
    }

    #[test]
    fn garbage_version_params_are_invalid_params() {
        let runtime = init_runtime().unwrap();

        for bad in ["", "foo", "4.15", "4.15.5+amd64", "4.15.x", "4,15,5"] {
            let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
            let future_processed_graph = plugin.run_internal(InternalIO {
                graph: Default::default(),
                parameters: [("version", bad)]
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            });

            let result = runtime.block_on(future_processed_graph);
            let err = format!("{}", result.err().expect("expected an error"));
            assert!(
                err.contains("does not match regex"),
                "unexpected error for '{}': {}",
                bad,
                err
            );
        }
    }

    #[test]
    fn valid_version_params_pass_validation() {
        let runtime = init_runtime().unwrap();

        for good in ["4.15.5", "4.15.5-rc.0", "4.15.0-0.nightly-2026-12-17"] {
            let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
            let input_graph = cincinnati::Graph::default();
            let future_processed_graph = plugin.run_internal(InternalIO {
                graph: input_graph.clone(),
                parameters: [("version", good)]
                    .iter()
                    .map(|(k, v)| (k.to_string(), v.to_string()))
                    .collect(),
            });

            let result = runtime.block_on(future_processed_graph);
            assert!(result.is_ok(), "expected Ok for version '{}'", good);
            assert_eq!(result.unwrap().graph, input_graph);
        }
    }
}
