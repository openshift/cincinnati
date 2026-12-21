use smart_default::SmartDefault;

/// ConditionalEdge stores the conditional edges
#[derive(Debug, Serialize, Deserialize, SmartDefault, Clone)]
#[serde(default)]
pub struct ConditionalEdge {
    #[serde(skip_serializing)]
    pub edge_regex: ConditionalUpdateEdge,
    pub edges: Vec<ConditionalUpdateEdge>,
    pub risks: Vec<ConditionalUpdateRisk>,
}

/// Stores an instance of the Edge
#[derive(Debug, Serialize, Deserialize, SmartDefault, Clone, Eq, PartialEq, Hash)]
#[serde(default)]
pub struct ConditionalUpdateEdge {
    pub from: String,
    pub to: String,
}

/// Stores the Risk and its matching rules
#[derive(Debug, Serialize, Deserialize, SmartDefault, Clone, Eq, PartialEq, Hash)]
#[serde(default)]
pub struct ConditionalUpdateRisk {
    pub url: String,
    pub name: String,
    pub message: String,
    #[serde(rename = "matchingRules")]
    pub matching_rules: Vec<ClusterCondition>,
}

/// ClusterCondition has the Type and PromQL query used to identify the blocked clusters
#[derive(Debug, Serialize, Deserialize, SmartDefault, Clone, Eq, PartialEq, Hash)]
#[serde(default)]
pub struct ClusterCondition {
    #[serde(rename = "type")]
    pub condition_type: String,
    #[serde(skip_serializing_if = "PromQLClusterCondition::is_empty")]
    pub promql: PromQLClusterCondition,
}

/// Contains the PromQL string
#[derive(Debug, Serialize, Deserialize, SmartDefault, Clone, Eq, PartialEq, Hash)]
#[serde(default)]
pub struct PromQLClusterCondition {
    pub promql: String,
}

impl ConditionalEdge {
    /// gets the mutable vector of edges
    pub fn mut_edges(&mut self) -> &mut Vec<ConditionalUpdateEdge> {
        &mut self.edges
    }
}

impl PromQLClusterCondition {
    /// returns true if there is no PromQL condition to serialize.
    pub fn is_empty(&self) -> bool {
        self.promql.is_empty()
    }
}

/// Drops any conditional edge whose `from` or `to` version is contained in
/// `removed_versions` and returns the number of edges dropped. Conditional-edge
/// groups left without any edges are dropped as well.
pub(crate) fn remove_versions_from_conditional_edges(
    ce: &mut Vec<ConditionalEdge>,
    removed_versions: &std::collections::HashSet<String>,
) -> usize {
    let mut edges_removed: usize = 0;
    ce.iter_mut().for_each(|ce: &mut ConditionalEdge| {
        let total_edges = ce.edges.len();
        ce.edges
            .retain(|e| !removed_versions.contains(&e.from) && !removed_versions.contains(&e.to));
        edges_removed += total_edges - ce.edges.len();
    });
    ce.retain(|ce| !ce.edges.is_empty());
    edges_removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn remove_versions_drops_edges_and_emptied_groups() {
        use std::collections::HashSet;
        let mut ce = vec![ConditionalEdge {
            edge_regex: ConditionalUpdateEdge::default(),
            edges: vec![
                ConditionalUpdateEdge {
                    from: "4.15.4".into(),
                    to: "4.15.5".into(),
                },
                ConditionalUpdateEdge {
                    from: "4.15.5".into(),
                    to: "4.15.6".into(),
                },
            ],
            risks: vec![],
        }];
        let removed = HashSet::from(["4.15.4".to_string()]);
        let dropped = remove_versions_from_conditional_edges(&mut ce, &removed);
        assert_eq!(dropped, 1);
        assert_eq!(ce.len(), 1);
        assert_eq!(ce[0].edges.len(), 1);
        assert_eq!(ce[0].edges[0].from, "4.15.5");

        // removing the last surviving edge drops the group entirely
        let removed_all = HashSet::from(["4.15.5".to_string(), "4.15.6".to_string()]);
        let dropped = remove_versions_from_conditional_edges(&mut ce, &removed_all);
        assert_eq!(dropped, 1);
        assert!(ce.is_empty());
    }
}
