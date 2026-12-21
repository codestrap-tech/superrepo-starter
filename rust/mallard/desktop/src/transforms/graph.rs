use std::collections::{BTreeMap, BTreeSet, HashMap};

use mallard_protocol::transforms::{Graph, Storage, TransformSummary};

use super::layout::{Layout, layout};

pub(crate) fn id(summary: &TransformSummary) -> String {
    format!("{}/{}", summary.project, summary.name)
}

pub(crate) fn projects(graph: &Graph) -> Vec<String> {
    graph
        .transforms
        .iter()
        .map(|t| t.project.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

pub(crate) fn find<'a>(graph: &'a Graph, id: &str) -> Option<&'a TransformSummary> {
    graph.transforms.iter().find(|t| self::id(t) == id)
}

pub(crate) fn writer<'a>(graph: &'a Graph, table: &str) -> Option<&'a TransformSummary> {
    graph
        .transforms
        .iter()
        .find(|t| t.outputs.iter().any(|o| o == table))
}

pub(crate) enum Node {
    Transform {
        index: usize,
        id: String,
    },
    Input {
        table: String,
        producer: Option<usize>,
    },
    Source {
        kind: Storage,
        bucket: String,
        prefixes: Vec<String>,
    },
    CopyTarget(Storage),
}

pub(crate) struct ProjectGraph {
    pub nodes: Vec<Node>,
    pub ups: Vec<Vec<usize>>,
    pub layout: Layout,
}

impl ProjectGraph {
    pub(crate) fn of(graph: &Graph, project: &str) -> Self {
        let members: Vec<usize> = (0..graph.transforms.len())
            .filter(|&ix| graph.transforms[ix].project == project)
            .collect();
        let mut nodes = Vec::new();
        let mut tables = HashMap::new();
        for &index in &members {
            let transform = &graph.transforms[index];
            for table in &transform.outputs {
                tables.insert(table, nodes.len());
            }
            nodes.push(Node::Transform {
                index,
                id: id(transform),
            });
        }
        let mut ups = vec![Vec::new(); nodes.len()];
        let mut sources = HashMap::new();
        for (node, &ix) in members.iter().enumerate() {
            let summary = &graph.transforms[ix];
            let mut inputs = BTreeSet::new();
            if let Some(source) = &summary.source {
                let key = (&source.bucket, &source.prefixes);
                let up = sources.entry(key).or_insert_with(|| {
                    nodes.push(Node::Source {
                        kind: source.kind.into(),
                        bucket: source.bucket.clone(),
                        prefixes: source.prefixes.clone(),
                    });
                    ups.push(Vec::new());
                    nodes.len() - 1
                });
                inputs.insert(*up);
            }
            for read in &summary.reads {
                let up = tables.entry(read).or_insert_with(|| {
                    nodes.push(Node::Input {
                        table: read.clone(),
                        producer: graph
                            .transforms
                            .iter()
                            .position(|t| t.outputs.contains(read)),
                    });
                    ups.push(Vec::new());
                    nodes.len() - 1
                });
                inputs.insert(*up);
            }
            ups[node] = inputs.into_iter().collect();
        }
        let mut targets: BTreeMap<_, BTreeSet<_>> = BTreeMap::new();
        for copy in &graph.copies {
            for table in &copy.tables {
                if let Some(&ix) = tables.get(table)
                    && matches!(nodes[ix], Node::Transform { .. })
                {
                    targets.entry(&copy.destination).or_default().insert(ix);
                }
            }
        }
        for (name, inputs) in targets {
            nodes.push(Node::CopyTarget(name.clone()));
            ups.push(inputs.into_iter().collect());
        }
        Self {
            layout: layout(&ups),
            nodes,
            ups,
        }
    }

    pub(crate) fn position(&self, transform: &str) -> Option<usize> {
        self.nodes
            .iter()
            .position(|node| matches!(node, Node::Transform {id, ..} if id == transform))
    }

    pub(crate) fn consumes(&self, graph: &Graph, node: usize, table: &str) -> bool {
        match &self.nodes[node] {
            Node::Transform { index, .. } => graph.transforms[*index]
                .reads
                .iter()
                .any(|read| read == table),
            Node::CopyTarget(destination) => graph.copies.iter().any(|copy| {
                &copy.destination == destination && copy.tables.iter().any(|t| t == table)
            }),
            _ => false,
        }
    }

    pub(crate) fn edges(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        self.ups
            .iter()
            .enumerate()
            .flat_map(|(down, ups)| ups.iter().map(move |&up| (up, down)))
    }
}

pub(crate) fn waiting(graph: &Graph, id: &str) -> Vec<String> {
    graph
        .transforms
        .iter()
        .filter(|t| t.blocked_by.iter().any(|b| b == id))
        .map(|t| t.name.clone())
        .collect()
}

pub(crate) fn copies(graph: &Graph, outputs: &[String]) -> Vec<(Storage, usize)> {
    let mut targets = BTreeMap::new();
    for copy in &graph.copies {
        for table in &copy.tables {
            if outputs.contains(table) {
                targets
                    .entry(&copy.destination)
                    .or_insert_with(BTreeSet::new)
                    .insert(table);
            }
        }
    }
    targets
        .into_iter()
        .map(|(target, tables)| (target.clone(), tables.len()))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transforms::layout::NODE_W;
    use mallard_protocol::transforms::{Copy, Schedule, Source, SourceKind};

    fn load(name: &str, outputs: &[&str], days: u32) -> TransformSummary {
        TransformSummary {
            project: "shop".into(),
            name: name.into(),
            version: 1,
            lake_schema: "shop".into(),
            source: Some(Source {
                kind: SourceKind::R2,
                connection: "input".into(),
                account_id: Some("0".repeat(32)),
                bucket: "shop-inbox".into(),
                prefixes: vec!["sales/".into()],
                lookback_days: days,
                batch_files: 10,
            }),
            reads: vec![],
            outputs: outputs.iter().map(|s| s.to_string()).collect(),
            schedule: Schedule::Manual,
            next_run_at: None,
            last_success_at: None,
            warning: false,
            blocked_by: vec![],
            consecutive_failures: 0,
            active_run: None,
            last_run: None,
        }
    }

    #[test]
    fn project_status_includes_both_failed_transforms_and_counts_their_shared_reader_once() {
        let mut graph = Graph {
            transforms: vec![
                load("orders", &["shop.orders", "shop.items"], 1),
                load("payments", &["shop.payments"], 1),
                load("report", &["shop.report"], 1),
            ],
            copies: vec![],
            can_edit: false,
            can_run: false,
        };
        graph.transforms[0].consecutive_failures = 2;
        graph.transforms[1].consecutive_failures = 1;
        graph.transforms[2].blocked_by = vec!["shop/orders".into(), "shop/payments".into()];
        let line = crate::transforms::status::project_line(&graph, "shop");
        assert_eq!(
            line.trouble.as_deref(),
            Some("orders and payments are failing")
        );
        assert_eq!(line.rest, ", so report is blocked");
    }

    #[test]
    fn each_writer_has_one_node_with_distinct_inputs_and_table_specific_targets() {
        let mut report = load("report", &["shop.report"], 0);
        report.source = None;
        report.reads = vec![
            "shop.orders".into(),
            "shop.items".into(),
            "other.costs".into(),
        ];
        let sales = Storage::R2DataCatalog {
            target: None,
            namespace: "sales".into(),
        };
        let graph = Graph {
            transforms: vec![
                load("orders", &["shop.orders", "shop.items"], 1),
                load("payments", &["shop.payments"], 7),
                report,
            ],
            copies: vec![
                Copy {
                    destination: sales.clone(),
                    tables: vec!["shop.items".into(), "other.costs".into()],
                },
                Copy {
                    destination: sales.clone(),
                    tables: vec!["shop.payments".into(), "shop.items".into()],
                },
                Copy {
                    destination: Storage::Glue {
                        database: "finance".into(),
                    },
                    tables: vec!["other.costs".into()],
                },
            ],
            can_edit: false,
            can_run: false,
        };
        let shown = ProjectGraph::of(&graph, "shop");
        let pos = |name| shown.position(name).unwrap();
        let source = shown
            .nodes
            .iter()
            .position(|n| matches!(n, Node::Source { .. }))
            .unwrap();
        let target = shown
            .nodes
            .iter()
            .position(|n| matches!(n, Node::CopyTarget(name) if name == &sales))
            .unwrap();
        let costs = shown
            .nodes
            .iter()
            .position(|n| matches!(n, Node::Input { table, .. } if table == "other.costs"))
            .unwrap();
        let orders = pos("shop/orders");
        let payments = pos("shop/payments");
        let report = pos("shop/report");
        assert_eq!(shown.nodes.len(), 6);
        assert_eq!(shown.ups[orders], [source]);
        assert_eq!(shown.ups[payments], [source]);
        assert_eq!(shown.ups[target], [orders, payments]);
        assert_eq!(shown.ups[report], [orders, costs]);
        assert!(shown.consumes(&graph, target, "shop.items"));
        assert!(!shown.consumes(&graph, target, "shop.orders"));
        assert!(shown.consumes(&graph, report, "shop.orders"));
        assert_eq!(copies(&graph, &graph.transforms[0].outputs), [(sales, 1)]);
        assert!(copies(&graph, &["shop.orders".into()]).is_empty());
        for (up, down) in shown.edges() {
            assert!(shown.layout.spots[up].x + NODE_W < shown.layout.spots[down].x);
        }
    }
}
