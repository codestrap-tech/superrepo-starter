use std::collections::HashMap;

pub(crate) const NODE_W: f32 = 252.;
pub(crate) const NODE_H: f32 = 66.;
pub(crate) const GAP_X: f32 = 48.;
const GAP_Y: f32 = 26.;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spot {
    pub x: f32,
    pub y: f32,
}

#[derive(Debug)]
pub(crate) struct Layout {
    pub spots: Vec<Spot>,
    pub width: f32,
    pub height: f32,
}

impl Layout {
    pub fn edge(&self, up: usize, down: usize) -> Vec<Spot> {
        let (a, b) = (self.spots[up], self.spots[down]);
        let mut from = Spot {
            x: a.x + NODE_W,
            y: a.y + NODE_H / 2.,
        };
        let mut to = Spot {
            x: b.x - 2.,
            y: b.y + NODE_H / 2.,
        };
        if to.x - from.x <= GAP_X {
            return vec![from, to];
        }
        let lane = if b.y >= a.y {
            b.y - GAP_Y / 2.
        } else {
            b.y + NODE_H + GAP_Y / 2.
        };
        from.y += (lane - from.y).signum() * NODE_H / 4.;
        to.y += (lane - to.y).signum() * NODE_H / 4.;
        vec![
            from,
            Spot {
                x: from.x + GAP_X,
                y: lane,
            },
            Spot {
                x: b.x - GAP_X,
                y: lane,
            },
            to,
        ]
    }
}

pub(crate) fn layout(ups: &[Vec<usize>]) -> Layout {
    let count = ups.len();
    let mut downs = vec![Vec::new(); count];
    for (node, inputs) in ups.iter().enumerate() {
        for &up in inputs {
            downs[up].push(node);
        }
    }
    let mut rank: Vec<Option<usize>> = vec![None; count];
    for node in 0..count {
        rank_of(node, ups, &mut rank, &mut vec![false; count]);
    }
    let rank: Vec<usize> = rank.into_iter().map(Option::unwrap_or_default).collect();
    let mut component = vec![usize::MAX; count];
    let mut components = 0;
    for start in 0..count {
        if component[start] != usize::MAX {
            continue;
        }
        let mut stack = vec![start];
        while let Some(node) = stack.pop() {
            if component[node] != usize::MAX {
                continue;
            }
            component[node] = components;
            stack.extend(ups[node].iter().chain(&downs[node]));
        }
        components += 1;
    }
    let mut row = vec![0f32; count];
    let mut base = 0f32;
    for k in 0..components {
        let members: Vec<usize> = (0..count).filter(|&n| component[n] == k).collect();
        let deepest = members.iter().map(|&n| rank[n]).max().unwrap_or(0);
        let mut span = 0f32;
        let mut placed: HashMap<usize, f32> = HashMap::new();
        for r in 0..=deepest {
            let mut list: Vec<(usize, f32)> = members
                .iter()
                .filter(|&&n| rank[n] == r)
                .enumerate()
                .map(|(i, &n)| {
                    let wanted: Vec<f32> = ups[n]
                        .iter()
                        .filter_map(|u| placed.get(u))
                        .copied()
                        .collect();
                    let want = if wanted.is_empty() {
                        i as f32
                    } else {
                        wanted.iter().sum::<f32>() / wanted.len() as f32
                    };
                    (n, want)
                })
                .collect();
            list.sort_by(|a, b| a.1.total_cmp(&b.1));
            let mut previous = f32::NEG_INFINITY;
            for (n, want) in list {
                let at = want.round().max(previous + 1.);
                previous = at;
                placed.insert(n, at);
                span = span.max(at);
            }
        }
        for (n, at) in placed {
            row[n] = at + base;
        }
        base += span + 1.5;
    }
    let spots: Vec<Spot> = (0..count)
        .map(|n| Spot {
            x: rank[n] as f32 * (NODE_W + GAP_X),
            y: row[n] * (NODE_H + GAP_Y),
        })
        .collect();
    let width = spots.iter().map(|s| s.x + NODE_W).fold(0., f32::max);
    let height = spots.iter().map(|s| s.y + NODE_H).fold(0., f32::max);
    Layout {
        spots,
        width,
        height,
    }
}

fn rank_of(
    node: usize,
    ups: &[Vec<usize>],
    rank: &mut [Option<usize>],
    visiting: &mut [bool],
) -> usize {
    if let Some(known) = rank[node] {
        return known;
    }
    if visiting[node] {
        return 0;
    }
    visiting[node] = true;
    let found = ups[node]
        .iter()
        .map(|&up| rank_of(up, ups, rank, visiting) + 1)
        .max()
        .unwrap_or(0);
    visiting[node] = false;
    rank[node] = Some(found);
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_direct_copy_to_a_later_destination_clears_the_intermediate_transforms() {
        let graph = layout(&[vec![], vec![0], vec![1], vec![0, 2]]);
        let direct = graph.edge(0, 3);
        assert_eq!(direct[1].y, direct[2].y);
        for node in &graph.spots[1..=2] {
            assert!(direct[1].x <= node.x && direct[2].x >= node.x + NODE_W);
            assert!(direct[1].y < node.y || direct[1].y > node.y + NODE_H);
        }
        assert_ne!(direct.last(), graph.edge(2, 3).last());
    }
}
