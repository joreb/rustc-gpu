//! CPU reference solver for monotone dataflow problems over a control-flow
//! graph, with a bit-parallel dense representation.
//!
//! This crate is the oracle. Every GPU kernel in `rustc-gpu` must reproduce
//! these results bit for bit, and the differential tests here are what make
//! that claim checkable.
//!
//! The problem shape matters: a forward, may-analysis over `n` nodes with a
//! universe of `k` facts is a fixed point over dense bitsets. Each round is
//! `n` independent, branch-free word operations. That is the shape GPUs are
//! good at, and the shape MIR borrow-check dataflow already has.

#![forbid(unsafe_code)]

/// A dense set of facts `0..bits`, stored as 64-bit words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BitSet {
    words: Vec<u64>,
    bits: usize,
}

impl BitSet {
    /// An empty set over `bits` facts.
    pub fn new(bits: usize) -> Self {
        Self {
            words: vec![0; bits.div_ceil(64)],
            bits,
        }
    }

    /// Number of facts this set can hold.
    pub fn universe(&self) -> usize {
        self.bits
    }

    /// The raw 64-bit words, least significant word first.
    ///
    /// Exposed so a GPU port can upload a set without a conversion step and
    /// return one without losing the padding bits.
    pub fn words(&self) -> &[u64] {
        &self.words
    }

    /// Rebuilds a set from raw words. `words` must be `bits.div_ceil(64)` long.
    ///
    /// # Panics
    ///
    /// Panics if `words` has the wrong length for `bits`.
    pub fn from_words(words: Vec<u64>, bits: usize) -> Self {
        assert_eq!(
            words.len(),
            bits.div_ceil(64),
            "word count does not match the universe"
        );
        Self { words, bits }
    }

    /// Adds `fact`.
    #[inline]
    pub fn insert(&mut self, fact: u32) {
        let f = fact as usize;
        debug_assert!(f < self.bits, "fact {f} outside universe {}", self.bits);
        self.words[f / 64] |= 1u64 << (f % 64);
    }

    /// `true` when `fact` is present.
    #[inline]
    pub fn contains(&self, fact: u32) -> bool {
        let f = fact as usize;
        f < self.bits && self.words[f / 64] & (1u64 << (f % 64)) != 0
    }

    /// Removes every fact in `other`.
    #[inline]
    pub fn difference_assign(&mut self, other: &BitSet) {
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            *a &= !*b;
        }
    }

    /// Adds every fact in `other`. Returns `true` if anything changed.
    #[inline]
    pub fn union_assign(&mut self, other: &BitSet) -> bool {
        let mut changed = false;
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            let new = *a | *b;
            changed |= new != *a;
            *a = new;
        }
        changed
    }

    /// Adds every fact in `other` without tracking change.
    #[inline]
    pub fn union(&mut self, other: &BitSet) {
        for (a, b) in self.words.iter_mut().zip(&other.words) {
            *a |= *b;
        }
    }

    /// Number of facts present.
    pub fn count(&self) -> u32 {
        self.words.iter().map(|w| w.count_ones()).sum()
    }

    /// The facts present, ascending.
    pub fn iter(&self) -> impl Iterator<Item = u32> + '_ {
        (0..self.bits as u32).filter(move |f| self.contains(*f))
    }
}

/// A control-flow graph plus transfer functions for one forward may-analysis.
///
/// For a node `n`: `in[n] = gen[n] ∪ ⋃ out[p]` over predecessors `p`, and
/// `out[n] = in[n] \ kill[n]`.
#[derive(Clone, Debug)]
pub struct Cfg {
    succ: Vec<Vec<u32>>,
    pred: Vec<Vec<u32>>,
    gen: Vec<BitSet>,
    kill: Vec<BitSet>,
    universe: usize,
}

impl Cfg {
    /// Builds a graph from a successor list. Validates the shape.
    ///
    /// # Panics
    ///
    /// Panics if the graph is empty or a successor index is out of range.
    pub fn new(succ: Vec<Vec<u32>>, gen: Vec<BitSet>, kill: Vec<BitSet>) -> Self {
        let n = succ.len();
        assert!(n > 0, "a dataflow problem needs at least one node");
        assert_eq!(gen.len(), n, "one gen set per node");
        assert_eq!(kill.len(), n, "one kill set per node");
        let universe = gen.first().map_or(0, BitSet::universe);

        let mut pred = vec![Vec::new(); n];
        for (from, tos) in succ.iter().enumerate() {
            for &to in tos {
                assert!((to as usize) < n, "successor {to} out of range");
                pred[to as usize].push(from as u32);
            }
        }

        Self {
            succ,
            pred,
            gen,
            kill,
            universe,
        }
    }

    /// Number of nodes.
    pub fn len(&self) -> usize {
        self.succ.len()
    }

    /// `true` when the graph has no nodes. Cannot happen for a `Cfg`.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// Number of facts in the universe.
    pub fn universe(&self) -> usize {
        self.universe
    }

    /// Successors of `node`.
    pub fn succ(&self, node: usize) -> &[u32] {
        &self.succ[node]
    }

    /// Predecessors of `node`.
    pub fn pred(&self, node: usize) -> &[u32] {
        &self.pred[node]
    }

    /// The gen set of `node`: facts every path into the node carries.
    pub fn gen(&self, node: usize) -> &BitSet {
        &self.gen[node]
    }

    /// The kill set of `node`: facts the node's transfer function removes.
    pub fn kill(&self, node: usize) -> &BitSet {
        &self.kill[node]
    }

    /// Transfers `in` to `out` for `node`, returning the new `out`.
    pub fn transfer(&self, node: usize, in_set: &BitSet) -> BitSet {
        let mut out = in_set.clone();
        out.difference_assign(&self.kill[node]);
        out.union(&self.gen[node]);
        out
    }
}

/// A solved dataflow problem.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Solution {
    /// The in-set of every node.
    pub in_sets: Vec<BitSet>,
    /// The out-set of every node.
    pub out_sets: Vec<BitSet>,
    /// Rounds the solver took.
    pub rounds: usize,
}

impl Solution {
    /// The facts in the in-set of `node`, ascending.
    pub fn in_facts(&self, node: usize) -> Vec<u32> {
        self.in_sets[node].iter().collect()
    }

    /// The facts in the out-set of `node`, ascending.
    pub fn out_facts(&self, node: usize) -> Vec<u32> {
        self.out_sets[node].iter().collect()
    }
}

/// Round-robin solver: sweep every node until a full pass changes nothing.
///
/// Simple, cache-friendly, and the natural thing to port. `rounds` in the
/// result is the number of full passes, which is the number a GPU kernel would
/// either replicate or replace with a worklist.
pub fn solve_round_robin(cfg: &Cfg) -> Solution {
    let n = cfg.len();
    let mut in_sets = vec![BitSet::new(cfg.universe()); n];
    let mut out_sets = vec![BitSet::new(cfg.universe()); n];
    let mut rounds = 0;

    loop {
        rounds += 1;
        let mut changed = false;
        for node in 0..n {
            let mut merged = cfg.gen[node].clone();
            for &p in cfg.pred(node) {
                merged.union(&out_sets[p as usize]);
            }
            let out = cfg.transfer(node, &merged);
            if out != out_sets[node] || merged != in_sets[node] {
                in_sets[node] = merged;
                out_sets[node] = out;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }

    Solution {
        in_sets,
        out_sets,
        rounds,
    }
}

/// Worklist solver: only revisit a node when a predecessor's out-set moved.
///
/// This is the implementation a real compiler would keep; the round-robin
/// version exists because it is the one whose inner loop is a clean candidate
/// for a GPU kernel.
pub fn solve_worklist(cfg: &Cfg) -> Solution {
    let n = cfg.len();
    let mut in_sets = vec![BitSet::new(cfg.universe()); n];
    let mut out_sets = vec![BitSet::new(cfg.universe()); n];
    let mut queued = vec![true; n];
    let mut queue: Vec<u32> = (0..n as u32).collect();
    let mut rounds = 0;

    while let Some(node) = queue.pop() {
        rounds += 1;
        queued[node as usize] = false;

        let mut merged = cfg.gen[node as usize].clone();
        for &p in cfg.pred(node as usize) {
            merged.union(&out_sets[p as usize]);
        }
        let out = cfg.transfer(node as usize, &merged);
        if out == out_sets[node as usize] && merged == in_sets[node as usize] {
            continue;
        }
        in_sets[node as usize] = merged;
        out_sets[node as usize] = out;

        for &s in cfg.succ(node as usize) {
            if !queued[s as usize] {
                queued[s as usize] = true;
                queue.push(s);
            }
        }
    }

    Solution {
        in_sets,
        out_sets,
        rounds,
    }
}

#[cfg(test)]
// Index loops mirror the GPU kernel's shape, where flat indices are the
// natural formulation. Rewriting them as iterators would obscure that.
#[allow(clippy::needless_range_loop)]
mod tests {
    use super::*;

    fn set(universe: usize, facts: &[u32]) -> BitSet {
        let mut s = BitSet::new(universe);
        for &f in facts {
            s.insert(f);
        }
        s
    }

    #[test]
    fn bitset_basics() {
        let mut s = BitSet::new(130);
        assert_eq!(s.universe(), 130);
        s.insert(0);
        s.insert(64);
        s.insert(129);
        assert!(s.contains(0) && s.contains(64) && s.contains(129));
        assert!(!s.contains(1) && !s.contains(130));
        assert_eq!(s.count(), 3);
        assert_eq!(s.iter().collect::<Vec<_>>(), vec![0, 64, 129]);

        let mut t = set(130, &[0, 5]);
        assert!(t.union_assign(&s));
        assert!(!t.union_assign(&s), "second union is a no-op");
        assert_eq!(t.count(), 4);

        t.difference_assign(&s);
        assert_eq!(t.iter().collect::<Vec<_>>(), vec![5]);
    }

    #[test]
    fn straight_line_propagates() {
        // 0 -> 1 -> 2, gen: {a}, {}, {b}, kill: {}, {a}, {}
        let cfg = Cfg::new(
            vec![vec![1], vec![2], vec![]],
            vec![set(3, &[0]), set(3, &[]), set(3, &[1])],
            vec![set(3, &[]), set(3, &[0]), set(3, &[])],
        );
        let s = solve_round_robin(&cfg);
        assert_eq!(s.in_facts(0), vec![0]);
        assert_eq!(s.in_facts(1), vec![0], "in[1] carries the predecessor out");
        assert_eq!(s.out_facts(1), Vec::<u32>::new(), "kill empties it");
        assert_eq!(s.in_facts(2), vec![1]);
    }

    #[test]
    fn loop_reaches_fixed_point() {
        // 0 -> 1 -> 2 -> 1 (back edge), 2 -> 3
        let cfg = Cfg::new(
            vec![vec![1], vec![2], vec![1, 3], vec![]],
            vec![set(2, &[0]), set(2, &[]), set(2, &[1]), set(2, &[])],
            vec![set(2, &[]), set(2, &[]), set(2, &[]), set(2, &[])],
        );
        let rr = solve_round_robin(&cfg);
        let wl = solve_worklist(&cfg);
        assert_eq!(rr.in_sets, wl.in_sets);
        assert!(rr.rounds > 1, "a loop takes more than one pass");
        assert_eq!(
            rr.in_facts(1),
            vec![0, 1],
            "the back edge adds 2's gen fact"
        );
        assert_eq!(
            rr.in_facts(3),
            vec![0, 1],
            "the loop's facts reach the exit"
        );
    }

    // --- randomised differential test against a naive oracle ---

    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }

        fn below(&mut self, n: u64) -> u64 {
            self.next() % n
        }

        fn chance(&mut self, percent: u64) -> bool {
            self.below(100) < percent
        }
    }

    fn random_cfg(rng: &mut Rng) -> Cfg {
        let n = 1 + rng.below(40) as usize;
        let universe = 1 + rng.below(96) as usize;

        let mut succ = vec![Vec::new(); n];
        for from in 0..n {
            for to in (from + 1)..n {
                // Mostly forward edges, some skips, occasional back edges.
                let p = if to == from + 1 { 85 } else { 20 };
                if rng.chance(p) {
                    succ[from].push(to as u32);
                }
            }
            if from + 1 < n && succ[from].is_empty() {
                succ[from].push((from + 1) as u32);
            }
            if from > 0 && rng.chance(8) {
                let back = rng.below(from as u64) as u32;
                succ[from].push(back);
            }
        }

        let mut gen = Vec::with_capacity(n);
        let mut kill = Vec::with_capacity(n);
        for _ in 0..n {
            let mut g = BitSet::new(universe);
            let mut k = BitSet::new(universe);
            for fact in 0..universe {
                if rng.chance(15) {
                    g.insert(fact as u32);
                } else if rng.chance(15) {
                    k.insert(fact as u32);
                }
            }
            gen.push(g);
            kill.push(k);
        }

        Cfg::new(succ, gen, kill)
    }

    fn naive_solve(cfg: &Cfg) -> Vec<Vec<bool>> {
        let n = cfg.len();
        let u = cfg.universe();
        let mut in_sets = vec![vec![false; u]; n];
        let mut out_sets = vec![vec![false; u]; n];
        loop {
            let mut changed = false;
            for node in 0..n {
                let mut merged = (0..u)
                    .map(|f| cfg.gen[node].contains(f as u32))
                    .collect::<Vec<_>>();
                for &p in cfg.pred(node) {
                    for f in 0..u {
                        merged[f] |= out_sets[p as usize][f];
                    }
                }
                let mut out = merged.clone();
                for f in 0..u {
                    if cfg.kill[node].contains(f as u32) {
                        out[f] = false;
                    }
                }
                if merged != in_sets[node] || out != out_sets[node] {
                    in_sets[node] = merged;
                    out_sets[node] = out;
                    changed = true;
                }
            }
            if !changed {
                return in_sets;
            }
        }
    }

    #[test]
    fn random_graphs_match_the_oracle() {
        let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
        for case in 0..300 {
            let cfg = random_cfg(&mut rng);
            let naive = naive_solve(&cfg);
            let rr = solve_round_robin(&cfg);
            let wl = solve_worklist(&cfg);

            for node in 0..cfg.len() {
                let got: Vec<bool> = (0..cfg.universe())
                    .map(|f| rr.in_sets[node].contains(f as u32))
                    .collect();
                assert_eq!(got, naive[node], "case {case}, node {node}");
            }
            assert_eq!(rr.in_sets, wl.in_sets, "case {case}: solvers disagree");
            assert_eq!(rr.out_sets, wl.out_sets, "case {case}: solvers disagree");
        }
    }

    #[test]
    fn solution_is_stable_when_run_twice() {
        let mut rng = Rng(42);
        let cfg = random_cfg(&mut rng);
        let a = solve_round_robin(&cfg);
        let b = solve_round_robin(&cfg);
        assert_eq!(a, b, "the solver is deterministic");
    }
}
