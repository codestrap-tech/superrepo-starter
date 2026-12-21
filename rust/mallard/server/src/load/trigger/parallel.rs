use super::State;
use std::collections::{BTreeMap, BTreeSet};

pub(super) struct Parallel {
    related: BTreeMap<String, BTreeSet<String>>,
    waiting: BTreeSet<String>,
}

impl Parallel {
    pub(super) fn new(states: &[State]) -> Self {
        let writers: BTreeMap<_, _> = states
            .iter()
            .flat_map(|s| s.definition.outputs.iter().map(move |output| (output, s)))
            .collect();
        let mut related = BTreeMap::<String, BTreeSet<String>>::new();
        let mut waiting = BTreeSet::new();
        for state in states {
            let name = state.definition.id();
            if state.running_reads.is_some() {
                waiting.insert(name.clone());
            }
            let mut stack = vec![state];
            let mut visited = BTreeSet::new();
            while let Some(node) = stack.pop() {
                let id = node.definition.id();
                if !visited.insert(id.clone()) {
                    continue;
                }
                related.entry(id.clone()).or_default().insert(name.clone());
                related.entry(name.clone()).or_default().insert(id);
                let pinned = node.running_reads.iter().flat_map(|reads| reads.iter());
                for input in node.definition.reads.iter().chain(pinned) {
                    if let Some(writer) = writers.get(input) {
                        stack.push(*writer);
                    }
                }
            }
        }
        Self { related, waiting }
    }

    pub(super) fn can_start(&mut self, name: String) -> bool {
        if self.related[&name].is_disjoint(&self.waiting) {
            return true;
        }
        self.waiting.insert(name);
        false
    }
}
