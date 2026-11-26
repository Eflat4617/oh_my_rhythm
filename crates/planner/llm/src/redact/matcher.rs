//! A small backtracking matcher with the semantics of an ECMAScript regular
//! expression: greedy quantifiers, alternatives tried in order, and the first
//! match in that order wins. The scanner's patterns are built from it instead
//! of the `regex` crate because the reference depends on that order (a
//! rejected greedy end is retried shorter, a negative lookahead after the
//! body picks the first end it accepts), which a leftmost-first automaton does
//! not expose. Every quantifier is bounded, so a match attempt reads at most
//! the pattern's `max_length` characters.

use std::cell::Cell;

/// One character class.
pub(super) type CharClass = fn(char) -> bool;

/// A pattern node.
#[derive(Debug)]
pub(super) enum Node {
    /// One character of the class.
    Class(CharClass),
    /// These characters in order.
    Literal(&'static str),
    /// Each node in turn.
    Seq(Vec<Node>),
    /// The first alternative that leads to a match.
    Alt(Vec<Node>),
    /// The node from `min` to `max` times, as many as possible first.
    Repeat(Box<Node>, usize, usize),
}

pub(super) const fn class(class: CharClass) -> Node {
    Node::Class(class)
}

pub(super) const fn lit(text: &'static str) -> Node {
    Node::Literal(text)
}

pub(super) const fn seq(nodes: Vec<Node>) -> Node {
    Node::Seq(nodes)
}

pub(super) const fn alt(nodes: Vec<Node>) -> Node {
    Node::Alt(nodes)
}

pub(super) fn repeat(node: Node, min: usize, max: usize) -> Node {
    Node::Repeat(Box::new(node), min, max)
}

pub(super) fn optional(node: Node) -> Node {
    repeat(node, 0, 1)
}

impl Node {
    /// Whether the node can match the empty string.
    fn nullable(&self) -> bool {
        match self {
            Self::Class(_) => false,
            Self::Literal(text) => text.is_empty(),
            Self::Seq(nodes) => nodes.iter().all(Self::nullable),
            Self::Alt(nodes) => nodes.iter().any(Self::nullable),
            Self::Repeat(node, min, _) => *min == 0 || node.nullable(),
        }
    }

    /// Whether a non-empty match of the node can begin with `c` (a filter
    /// before the matcher runs; never false for a start that can match).
    pub(super) fn can_start_with(&self, c: char) -> bool {
        match self {
            Self::Class(class) => class(c),
            Self::Literal(text) => text.starts_with(c),
            Self::Seq(nodes) => {
                for node in nodes {
                    if node.can_start_with(c) {
                        return true;
                    }
                    if !node.nullable() {
                        return false;
                    }
                }
                false
            }
            Self::Alt(nodes) => nodes.iter().any(|node| node.can_start_with(c)),
            Self::Repeat(node, _, max) => *max > 0 && node.can_start_with(c),
        }
    }
}

/// Runs nodes over one haystack, counting its steps.
pub(super) struct Matcher<'h> {
    hay: &'h [char],
    steps: &'h Cell<u64>,
}

impl<'h> Matcher<'h> {
    pub(super) const fn new(hay: &'h [char], steps: &'h Cell<u64>) -> Self {
        Self { hay, steps }
    }

    /// The end of the first match of `node` at `start` (in ECMAScript's
    /// order) whose end `accept` takes: a sticky `exec` with `accept` as the
    /// rest of the expression (a lookahead, or `$`).
    pub(super) fn first_end(
        &self,
        node: &Node,
        start: usize,
        accept: &mut dyn FnMut(usize) -> bool,
    ) -> Option<usize> {
        let mut found = None;
        self.node(node, start, &mut |end| {
            if accept(end) {
                found = Some(end);
                true
            } else {
                false
            }
        });
        found
    }

    /// The end of the first match at `start` (a sticky `exec`).
    pub(super) fn sticky(&self, node: &Node, start: usize) -> Option<usize> {
        self.first_end(node, start, &mut |_| true)
    }

    /// Whether `node` matches exactly `[start, end)` (`^(?:…)$` on the
    /// slice).
    pub(super) fn exact(&self, node: &Node, start: usize, end: usize) -> bool {
        let Some(hay) = self.hay.get(..end) else {
            return false;
        };
        Matcher::new(hay, self.steps)
            .first_end(node, start, &mut |at| at == end)
            .is_some()
    }

    fn tick(&self, steps: usize) {
        self.steps
            .set(self.steps.get().saturating_add(steps as u64 + 1));
    }

    fn node(&self, node: &Node, pos: usize, next: &mut dyn FnMut(usize) -> bool) -> bool {
        self.tick(0);
        match node {
            Node::Class(class) => self.hay.get(pos).is_some_and(|&c| class(c)) && next(pos + 1),
            Node::Literal(text) => {
                let mut at = pos;
                for expected in text.chars() {
                    if self.hay.get(at) != Some(&expected) {
                        return false;
                    }
                    at += 1;
                }
                next(at)
            }
            Node::Seq(nodes) => self.seq(nodes, pos, next),
            Node::Alt(options) => options.iter().any(|option| self.node(option, pos, next)),
            Node::Repeat(inner, min, max) => {
                if let Node::Class(class) = **inner {
                    // A class repeated: take the longest run, then give back
                    // one character at a time.
                    let available = self.hay.len().saturating_sub(pos).min(*max);
                    let mut run = 0;
                    while run < available && class(self.hay[pos + run]) {
                        run += 1;
                    }
                    self.tick(run);
                    run >= *min && (*min..=run).rev().any(|count| next(pos + count))
                } else {
                    self.repeat(inner, *min, *max, 0, pos, next)
                }
            }
        }
    }

    fn seq(&self, nodes: &[Node], pos: usize, next: &mut dyn FnMut(usize) -> bool) -> bool {
        match nodes {
            [] => next(pos),
            [only] => self.node(only, pos, next),
            [first, rest @ ..] => self.node(first, pos, &mut |at| self.seq(rest, at, next)),
        }
    }

    /// ECMAScript's RepeatMatcher: once `min` is reached an iteration may not
    /// match the empty string, and the greedy choice is to iterate again.
    fn repeat(
        &self,
        inner: &Node,
        min: usize,
        max: usize,
        count: usize,
        pos: usize,
        next: &mut dyn FnMut(usize) -> bool,
    ) -> bool {
        if count < max
            && self.node(inner, pos, &mut |at| {
                (count < min || at != pos) && self.repeat(inner, min, max, count + 1, at, next)
            })
        {
            return true;
        }
        count >= min && next(pos)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chars(text: &str) -> Vec<char> {
        text.chars().collect()
    }

    fn digit(c: char) -> bool {
        c.is_ascii_digit()
    }

    #[test]
    fn greedy_repeats_give_back_one_character_at_a_time() {
        let steps = Cell::new(0);
        let hay = chars("12345x");
        let matcher = Matcher::new(&hay, &steps);
        let node = seq(vec![repeat(class(digit), 1, 3), repeat(class(digit), 2, 2)]);
        // \d{1,3}\d{2}: the first takes 3 and the second the next 2.
        assert_eq!(matcher.sticky(&node, 0), Some(5));
        // A lookahead that refuses that end makes the first give one back.
        assert_eq!(matcher.first_end(&node, 0, &mut |end| end != 5), Some(4));
        assert!(matcher.exact(&node, 0, 3));
        assert!(!matcher.exact(&node, 0, 2));
        assert!(steps.get() > 0);
    }

    #[test]
    fn alternatives_are_tried_in_order() {
        let steps = Cell::new(0);
        let hay = chars("abc");
        let matcher = Matcher::new(&hay, &steps);
        let node = alt(vec![lit("a"), lit("ab")]);
        assert_eq!(matcher.sticky(&node, 0), Some(1));
        assert_eq!(matcher.first_end(&node, 0, &mut |end| end == 2), Some(2));
        assert_eq!(matcher.sticky(&node, 1), None);
    }

    #[test]
    fn a_repeated_group_backtracks_into_its_iterations() {
        let steps = Cell::new(0);
        let hay = chars("1-22-333");
        let matcher = Matcher::new(&hay, &steps);
        // (?:-?\d{1,3}){2,4}
        let group = seq(vec![optional(lit("-")), repeat(class(digit), 1, 3)]);
        let node = repeat(group, 2, 4);
        assert_eq!(matcher.sticky(&node, 0), Some(8));
        assert_eq!(matcher.first_end(&node, 0, &mut |end| end < 8), Some(7));
        assert!(node.can_start_with('-') && node.can_start_with('5') && !node.can_start_with('x'));
    }
}
