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
use prometheus::Counter;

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

        // Accept any semver.org-valid string; build metadata (e.g. "+s390x", sent by
        // single-arch CVO clients) is tolerated and stripped before matching, mirroring
        // arch-filter's suffix stripping. Prereleases are part of release identity and
        // are kept.
        let version = parse_version(&version)?;

        let mut graph = internal_io.graph;

        let matched = graph.find_by_fn_mut(|release| release.version() == version);

        if matched.is_empty() {
            self.not_found_total.inc();
            trace!(
                "requested version '{}' not found in graph; returning empty graph",
                version
            );
            let all: Vec<(cincinnati::ReleaseId, String)> = graph.find_by_fn_mut(|_| true);
            let removed = delete_releases(&mut graph, all);
            // Guarantee the all-empty contract even if conditional edges in the
            // input graph reference versions that exist as no node.
            graph.conditional_edges = graph.conditional_edges.map(|_| Vec::new());
            trace!("removed {} releases", removed);
            return Ok(InternalIO {
                graph,
                parameters: internal_io.parameters,
            });
        }

        // Collect kept ids: the matched nodes, their DAG children, and the targets
        // of conditional edges originating from the requested version.
        let mut kept: Vec<cincinnati::ReleaseId> =
            matched.iter().map(|(id, _)| id.clone()).collect();

        for (id, _) in &matched {
            kept.extend(
                graph
                    .next_releases(id)
                    .map(|(_, node_index, _)| cincinnati::ReleaseId(node_index)),
            );
        }

        if let Some(ce) = graph.conditional_edges.as_ref() {
            let mut target_versions = std::collections::HashSet::new();
            for group in ce {
                for edge in &group.edges {
                    if edge.from == version {
                        target_versions.insert(edge.to.clone());
                    }
                }
            }
            if !target_versions.is_empty() {
                let targets =
                    graph.find_by_fn_mut(|release| target_versions.contains(release.version()));
                kept.extend(targets.into_iter().map(|(id, _)| id));
            }
        }

        // Remove everything that is not kept.
        let all = graph.find_by_fn_mut(|_| true);
        let to_remove: Vec<(cincinnati::ReleaseId, String)> = all
            .into_iter()
            .filter(|(id, _)| !kept.iter().any(|kept_id| kept_id == id))
            .collect();
        let removed = delete_releases(&mut graph, to_remove);
        trace!("removed {} releases", removed);

        Ok(InternalIO {
            graph,
            parameters: internal_io.parameters,
        })
    }
}

/// Parses a semver.org-valid version parameter. Build metadata is stripped
/// (mirroring arch-filter) and prereleases are preserved. The normalized form
/// is what gets exact-matched against graph releases.
fn parse_version(version: &str) -> Fallible<String> {
    semver::Version::parse(version)
        .map(|mut parsed| {
            parsed.build.clear();
            parsed.to_string()
        })
        .map_err(|_| {
            GraphError::InvalidParams(format!(
                "version '{}' is not valid semver (see https://semver.org/)",
                version
            ))
            .into()
        })
}

/// Removes the given releases from the graph and prunes conditional edges
/// referencing the removed versions. Returns the number of removed releases.
fn delete_releases(
    graph: &mut cincinnati::Graph,
    to_remove: Vec<(cincinnati::ReleaseId, String)>,
) -> usize {
    let removed_versions: std::collections::HashSet<String> = to_remove
        .iter()
        .map(|(_, version)| version.clone())
        .collect();
    let removed = graph.remove_releases(to_remove.into_iter().map(|(id, _)| id).collect());
    if let Some(ce) = graph.conditional_edges.as_mut() {
        crate::conditional_edges::remove_versions_from_conditional_edges(ce, &removed_versions);
    }
    removed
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

        for bad in [
            "",
            "foo",
            "4.15",
            "4.15.x",
            "4,15,5",
            "00.1.2",
            "4.15.5+build+meta",
        ] {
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
                err.contains("is not valid semver"),
                "unexpected error for '{}': {}",
                bad,
                err
            );
        }
    }

    #[test]
    fn valid_version_params_pass_validation() {
        let runtime = init_runtime().unwrap();

        for good in [
            "4.15.5",
            "4.15.5-rc.0",
            "4.15.0-0.nightly-2026-12-17",
            "4.15.5+amd64",
            "4.15.5+s390x",
        ] {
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

    fn sorted_versions(graph: &mut cincinnati::Graph) -> Vec<String> {
        let mut versions = Vec::new();
        graph
            .iter_releases_mut(|release| {
                versions.push(release.version().to_string());
                Ok(())
            })
            .unwrap();
        versions.sort();
        versions
    }

    fn assert_conditional_edge_set(graph: &cincinnati::Graph, expected: &[(&str, &str)]) {
        let ce = graph
            .conditional_edges
            .as_ref()
            .expect("conditional edges missing");
        let mut actual: Vec<(&str, &str)> = ce
            .iter()
            .flat_map(|group| group.edges.iter())
            .map(|e| (e.from.as_str(), e.to.as_str()))
            .collect();
        actual.sort();
        let mut expected_sorted: Vec<(&str, &str)> = expected.to_vec();
        expected_sorted.sort();
        assert_eq!(actual, expected_sorted);
    }

    fn run_plugin(
        plugin: Box<VersionFilterPlugin>,
        graph: cincinnati::Graph,
        version: &str,
    ) -> commons::prelude_errors::Fallible<cincinnati::Graph> {
        let runtime = init_runtime().unwrap();
        let future = plugin.run_internal(InternalIO {
            graph,
            parameters: [("version", version)]
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        });
        runtime.block_on(future).map(|io| io.graph)
    }

    #[test]
    fn unknown_version_returns_empty_graph_and_increments_metric() {
        let metadata: Vec<(usize, MapImpl<String, String>)> = [
            (0, [].iter().cloned().collect()),
            (1, [].iter().cloned().collect()),
        ]
        .to_vec();
        let input_graph = generate_custom_graph("image", metadata, Some(vec![(0, 1)]));

        let registry = prometheus::Registry::new();
        let plugin = Box::new(VersionFilterPlugin::try_new(Some(&registry)).unwrap());
        let processed_graph = run_plugin(plugin, input_graph, "9.9.9").unwrap();

        assert_eq!(processed_graph.releases_count(), 0);
        assert_eq!(processed_graph.dag.edge_count(), 0);
        assert!(matches!(&processed_graph.conditional_edges, Some(ce) if ce.is_empty()));

        let gathered = registry.gather();
        let family = gathered
            .iter()
            .find(|f| f.get_name() == "version_filter_not_found_total")
            .expect("not-found counter not registered");
        assert_eq!(family.get_metric()[0].get_counter().get_value(), 1.0);
    }

    #[test]
    fn unknown_version_empties_conditional_edges_even_with_phantom_endpoints() {
        use crate::conditional_edges::{ConditionalEdge, ConditionalUpdateEdge};

        // The input graph carries conditional edges referencing versions that
        // exist as no node. The all-empty contract of the not-found path must
        // hold regardless: conditionalEdges must come back empty too.
        let mut input_graph = cincinnati::Graph::default();
        input_graph.conditional_edges = Some(vec![ConditionalEdge {
            edge_regex: ConditionalUpdateEdge::default(),
            edges: vec![
                ConditionalUpdateEdge {
                    from: "1.0.0".to_string(),
                    to: "2.0.0".to_string(),
                },
                ConditionalUpdateEdge {
                    from: "3.0.0".to_string(),
                    to: "4.0.0".to_string(),
                },
            ],
            risks: vec![],
        }]);

        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let processed_graph = run_plugin(plugin, input_graph, "9.9.9").unwrap();

        assert_eq!(processed_graph.releases_count(), 0);
        assert!(matches!(&processed_graph.conditional_edges, Some(ce) if ce.is_empty()));
    }

    #[test]
    fn trims_to_matched_node_and_direct_children() {
        let metadata: Vec<(usize, MapImpl<String, String>)> = [
            (0, [].iter().cloned().collect()),
            (1, [].iter().cloned().collect()),
            (2, [].iter().cloned().collect()),
        ]
        .to_vec();
        let input_graph = generate_custom_graph("image", metadata, Some(vec![(0, 1), (1, 2)]));

        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let mut processed_graph = run_plugin(plugin, input_graph, "1.0.0").unwrap();

        assert_eq!(
            sorted_versions(&mut processed_graph),
            vec!["1.0.0", "2.0.0"]
        );
        assert_eq!(processed_graph.dag.edge_count(), 1);
    }

    #[test]
    fn build_metadata_is_stripped_before_matching() {
        let metadata: Vec<(usize, MapImpl<String, String>)> = [
            (0, [].iter().cloned().collect()),
            (1, [].iter().cloned().collect()),
            (2, [].iter().cloned().collect()),
        ]
        .to_vec();
        let input_graph = generate_custom_graph("image", metadata, Some(vec![(0, 1), (1, 2)]));

        // A CVO on a single-arch shard sends the suffixed form; the graph (post-arch-filter) is stripped.
        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let mut processed_graph = run_plugin(plugin, input_graph, "1.0.0+s390x").unwrap();

        assert_eq!(
            sorted_versions(&mut processed_graph),
            vec!["1.0.0", "2.0.0"]
        );
        assert_eq!(processed_graph.dag.edge_count(), 1);
    }

    #[test]
    fn keeps_conditional_edge_targets_without_dag_edges() {
        use crate::conditional_edges::{ConditionalEdge, ConditionalUpdateEdge};

        let metadata: Vec<(usize, MapImpl<String, String>)> = [
            (0, [].iter().cloned().collect()),
            (1, [].iter().cloned().collect()),
            (2, [].iter().cloned().collect()),
            (3, [].iter().cloned().collect()),
        ]
        .to_vec();
        let mut input_graph = generate_custom_graph("image", metadata, Some(vec![(0, 1)]));
        input_graph.conditional_edges = Some(vec![ConditionalEdge {
            edge_regex: ConditionalUpdateEdge::default(),
            edges: vec![ConditionalUpdateEdge {
                from: "0.0.0".to_string(),
                to: "2.0.0".to_string(),
            }],
            risks: vec![],
        }]);

        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let mut processed_graph = run_plugin(plugin, input_graph, "0.0.0").unwrap();

        // 3.0.0 is neither a DAG child nor a conditional target: it goes.
        assert_eq!(
            sorted_versions(&mut processed_graph),
            vec!["0.0.0", "1.0.0", "2.0.0"]
        );
        assert_conditional_edge_set(&processed_graph, &[("0.0.0", "2.0.0")]);
    }

    #[test]
    fn prunes_conditional_edges_partially_and_drops_emptied_groups() {
        use crate::conditional_edges::{ConditionalEdge, ConditionalUpdateEdge};

        let metadata: Vec<(usize, MapImpl<String, String>)> = [
            (0, [].iter().cloned().collect()),
            (1, [].iter().cloned().collect()),
            (2, [].iter().cloned().collect()),
            (3, [].iter().cloned().collect()),
        ]
        .to_vec();
        let mut input_graph = generate_custom_graph("image", metadata, Some(vec![(0, 1), (2, 3)]));
        input_graph.conditional_edges = Some(vec![
            ConditionalEdge {
                edge_regex: ConditionalUpdateEdge::default(),
                edges: vec![
                    ConditionalUpdateEdge {
                        from: "0.0.0".to_string(),
                        to: "1.0.0".to_string(),
                    },
                    ConditionalUpdateEdge {
                        from: "2.0.0".to_string(),
                        to: "3.0.0".to_string(),
                    },
                ],
                risks: vec![],
            },
            ConditionalEdge {
                edge_regex: ConditionalUpdateEdge::default(),
                edges: vec![ConditionalUpdateEdge {
                    from: "2.0.0".to_string(),
                    to: "3.0.0".to_string(),
                }],
                risks: vec![],
            },
        ]);

        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let processed_graph = run_plugin(plugin, input_graph, "0.0.0").unwrap();

        // The first group keeps only the surviving edge; the second group disappears.
        assert_eq!(
            processed_graph
                .conditional_edges
                .as_ref()
                .map(|ce| ce.len()),
            Some(1),
            "emptied group must be dropped"
        );
        assert_conditional_edge_set(&processed_graph, &[("0.0.0", "1.0.0")]);
    }

    #[test]
    fn conditional_edges_from_pruned_origin_are_dropped() {
        use crate::conditional_edges::{ConditionalEdge, ConditionalUpdateEdge};

        // param = a leaf; its DAG parent is pruned, so a conditional edge
        // originating from the pruned parent must be dropped.
        let metadata: Vec<(usize, MapImpl<String, String>)> = [
            (0, [].iter().cloned().collect()),
            (1, [].iter().cloned().collect()),
            (2, [].iter().cloned().collect()),
        ]
        .to_vec();
        let mut input_graph = generate_custom_graph("image", metadata, Some(vec![(0, 1), (1, 2)]));
        input_graph.conditional_edges = Some(vec![ConditionalEdge {
            edge_regex: ConditionalUpdateEdge::default(),
            edges: vec![ConditionalUpdateEdge {
                from: "1.0.0".to_string(),
                to: "2.0.0".to_string(),
            }],
            risks: vec![],
        }]);

        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let processed_graph = run_plugin(plugin, input_graph, "2.0.0").unwrap();

        assert!(
            processed_graph
                .conditional_edges
                .map(|ce| ce.is_empty())
                .unwrap_or(true),
            "edge from pruned origin must be dropped"
        );
    }

    #[test]
    fn abstract_and_concrete_match_are_both_kept() {
        use cincinnati::{AbstractRelease, ConcreteRelease, Release};

        let mut input_graph = cincinnati::Graph::default();
        let abstract_id = input_graph.dag.add_node(Release::Abstract(AbstractRelease {
            version: "1.0.0".to_string(),
        }));
        let concrete_id = input_graph.dag.add_node(Release::Concrete(ConcreteRelease {
            version: "1.0.0".to_string(),
            payload: "image:1.0.0".to_string(),
            metadata: Default::default(),
        }));
        let child_id = input_graph.dag.add_node(Release::Concrete(ConcreteRelease {
            version: "2.0.0".to_string(),
            payload: "image:2.0.0".to_string(),
            metadata: Default::default(),
        }));
        let unrelated_id = input_graph.dag.add_node(Release::Concrete(ConcreteRelease {
            version: "3.0.0".to_string(),
            payload: "image:3.0.0".to_string(),
            metadata: Default::default(),
        }));
        let _ = unrelated_id;
        input_graph
            .dag
            .add_edge(abstract_id, concrete_id, cincinnati::Empty {})
            .unwrap();
        input_graph
            .dag
            .add_edge(concrete_id, child_id, cincinnati::Empty {})
            .unwrap();

        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let mut processed_graph = run_plugin(plugin, input_graph, "1.0.0").unwrap();

        assert_eq!(
            sorted_versions(&mut processed_graph),
            vec!["1.0.0", "1.0.0", "2.0.0"]
        );
    }

    #[test]
    fn handling_none_conditional_edges_does_not_panic() {
        let metadata: Vec<(usize, MapImpl<String, String>)> = [
            (0, [].iter().cloned().collect()),
            (1, [].iter().cloned().collect()),
            (2, [].iter().cloned().collect()),
        ]
        .to_vec();
        let mut input_graph = generate_custom_graph("image", metadata, Some(vec![(0, 1), (1, 2)]));
        input_graph.conditional_edges = None;

        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let mut processed_graph = run_plugin(plugin, input_graph, "1.0.0").unwrap();

        assert_eq!(
            sorted_versions(&mut processed_graph),
            vec!["1.0.0", "2.0.0"]
        );
    }

    #[test]
    fn no_outgoing_edges_yields_single_node_graph() {
        let metadata: Vec<(usize, MapImpl<String, String>)> = [
            (0, [].iter().cloned().collect()),
            (1, [].iter().cloned().collect()),
        ]
        .to_vec();
        let input_graph = generate_custom_graph("image", metadata, Some(vec![(0, 1)]));

        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let mut processed_graph = run_plugin(plugin, input_graph, "1.0.0").unwrap();

        assert_eq!(sorted_versions(&mut processed_graph), vec!["1.0.0"]);
        assert_eq!(processed_graph.dag.edge_count(), 0);
    }

    #[test]
    fn matches_after_arch_filter_strips_build_metadata() {
        use crate::plugins::internal::arch_filter::ArchFilterPlugin;

        let metadata: Vec<(usize, MapImpl<String, String>)> = [
            (
                0,
                [
                    (String::from("version_suffix"), String::from("+amd64")),
                    (String::from("test_prefix.arch"), String::from("amd64")),
                ]
                .iter()
                .cloned()
                .collect(),
            ),
            (
                1,
                [
                    (String::from("version_suffix"), String::from("+amd64")),
                    (String::from("test_prefix.arch"), String::from("amd64")),
                ]
                .iter()
                .cloned()
                .collect(),
            ),
            (
                2,
                [
                    (String::from("version_suffix"), String::from("+amd64")),
                    (String::from("test_prefix.arch"), String::from("amd64")),
                ]
                .iter()
                .cloned()
                .collect(),
            ),
        ]
        .to_vec();
        let input_graph = generate_custom_graph("image", metadata, Some(vec![(0, 1), (1, 2)]));

        let runtime = init_runtime().unwrap();
        let arch_filter = Box::new(ArchFilterPlugin {
            key_prefix: "test_prefix".to_string(),
            key_suffix: "arch".to_string(),
            default_arch: "amd64".to_string(),
        });
        let arch_filtered = runtime
            .block_on(
                arch_filter.run_internal(InternalIO {
                    graph: input_graph,
                    parameters: [("arch", "amd64")]
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect(),
                }),
            )
            .unwrap()
            .graph;

        let plugin = Box::new(VersionFilterPlugin::try_new(None).unwrap());
        let mut processed_graph = run_plugin(plugin, arch_filtered, "1.0.0").unwrap();

        assert_eq!(
            sorted_versions(&mut processed_graph),
            vec!["1.0.0", "2.0.0"]
        );
    }
}
