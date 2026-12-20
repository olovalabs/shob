use std::fmt::Write;

use unicode_width::UnicodeWidthStr;

use super::MAX_SVG_BYTES;

#[derive(Clone, Copy, PartialEq)]
enum Shape {
    Box,
    Round,
    Decision,
}

struct Node<'a> {
    id: &'a str,
    label: &'a str,
    shape: Shape,
    rank: usize,
    rail: Option<i32>,
    x: i32,
    y: i32,
}

impl Node<'_> {
    fn width(&self) -> i32 {
        let width = self.label.width() as i32 * 9 + 28;
        if self.shape == Shape::Decision {
            width * 2
        } else {
            width.max(86)
        }
    }
}

struct Edge<'a> {
    from: usize,
    to: usize,
    label: &'a str,
    arrow: &'a str,
}

#[derive(Default)]
struct Graph<'a> {
    nodes: Vec<Node<'a>>,
    edges: Vec<Edge<'a>>,
}

fn label(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let text = raw
        .strip_prefix('"')
        .map_or(Some(raw), |s| s.strip_suffix('"'))?;
    (!text.is_empty() && text.width() <= 64 && !text.chars().any(char::is_control)).then_some(text)
}

impl<'a> Graph<'a> {
    fn node(&mut self, id: &'a str, definition: Option<(&'a str, Shape)>) -> Option<usize> {
        if id.is_empty()
            || id.width() > 64
            || !id
                .chars()
                .all(|c| c.is_alphanumeric() || c == '_' || c == '-')
        {
            return None;
        }
        let index = self
            .nodes
            .iter()
            .position(|node| node.id == id)
            .unwrap_or(self.nodes.len());
        if index == 32 {
            return None;
        }
        if index == self.nodes.len() {
            self.nodes.push(Node {
                id,
                label: id,
                shape: Shape::Box,
                rank: 0,
                rail: None,
                x: 0,
                y: 0,
            });
        }
        if let Some((text, shape)) = definition {
            let node = &mut self.nodes[index];
            node.label = label(text)?;
            node.shape = shape;
        }
        Some(index)
    }

    fn edge(&mut self, from: usize, to: usize, label: &'a str, arrow: &'a str) -> Option<()> {
        if self.edges.len() == 96 || from == to {
            return None;
        }
        self.edges.push(Edge {
            from,
            to,
            label,
            arrow,
        });
        Some(())
    }

    fn flow_node(&mut self, input: &mut &'a str) -> Option<usize> {
        let raw = input.trim_start();
        let end = raw
            .find(|c: char| !c.is_alphanumeric() && c != '_' && c != '-')
            .unwrap_or(raw.len());
        let id = raw[..end].trim_end_matches('-');
        *input = raw[id.len()..].trim_start();
        for (open, close, shape) in [
            ("([", "])", Shape::Round),
            ("((", "))", Shape::Round),
            ("[", "]", Shape::Box),
            ("(", ")", Shape::Round),
            ("{", "}", Shape::Decision),
        ] {
            if let Some(rest) = input.strip_prefix(open) {
                let (text, tail) = rest.split_once(close)?;
                *input = tail.trim_start();
                return self.node(id, Some((text, shape)));
            }
        }
        self.node(id, None)
    }

    fn group(&mut self, line: &mut &'a str) -> Option<smallvec::SmallVec<[usize; 4]>> {
        let mut nodes = smallvec::smallvec![self.flow_node(line)?];
        while let Some(rest) = line.strip_prefix('&') {
            *line = rest;
            let index = self.flow_node(line)?;
            if nodes.contains(&index) {
                return None;
            }
            nodes.push(index);
        }
        Some(nodes)
    }

    fn flow(&mut self, mut line: &'a str) -> Option<()> {
        let mut from = self.group(&mut line)?;
        while !line.is_empty() {
            let arrow = ["-->", "-.->", "==>", "---", "--"]
                .into_iter()
                .find(|a| line.starts_with(a))?;
            line = line[arrow.len()..].trim_start();
            let text = if arrow == "--" {
                let (text, tail) = line.split_once("-->")?;
                line = tail;
                label(text)?
            } else if let Some(rest) = line.strip_prefix('|') {
                let (text, tail) = rest.split_once('|')?;
                line = tail;
                label(text)?
            } else {
                ""
            };
            let to = self.group(&mut line)?;
            for &a in &from {
                for &b in &to {
                    self.edge(a, b, text, arrow)?;
                }
            }
            from = to;
        }
        Some(())
    }

    fn sequence(&mut self, line: &'a str) -> Option<()> {
        if let Some(rest) = line
            .strip_prefix("participant ")
            .or_else(|| line.strip_prefix("actor "))
        {
            let (id, name) = rest.split_once(" as ").unwrap_or((rest, rest));
            self.node(id.trim(), Some((name, Shape::Box)))?;
            return Some(());
        }
        let (pair, message) = line.split_once(':')?;
        let arrow = ["-->>", "->>", "-->", "->"]
            .into_iter()
            .find(|a| pair.contains(a))?;
        let (from, to) = pair.split_once(arrow)?;
        let from = self.node(from.trim(), None)?;
        let to = self.node(to.trim(), None)?;
        self.edge(from, to, label(message)?, arrow)
    }

    fn layout(&mut self, direction: &str, width: i32, gap: i32) -> Option<(i32, i32)> {
        if direction == "sequenceDiagram" {
            for (i, node) in self.nodes.iter_mut().enumerate() {
                node.x = width / 2 + 12 + i as i32 * (width + 32);
                node.y = 32;
            }
            return Some((
                self.nodes.last()?.x + width / 2 + 12,
                72 + 48 * self.edges.len() as i32,
            ));
        }
        // Only draw layered DAGs. A cycle or a long edge routed through a node is misleading.
        for _ in 0..self.nodes.len() {
            let mut changed = false;
            for edge in &self.edges {
                let rank = self.nodes[edge.from].rank + 1;
                if self.nodes[edge.to].rank < rank {
                    self.nodes[edge.to].rank = rank;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        if self
            .edges
            .iter()
            .any(|e| self.nodes[e.to].rank != self.nodes[e.from].rank + 1)
        {
            return None;
        }
        let last = self.nodes.iter().map(|n| n.rank).max()?;
        let horizontal = matches!(direction, "LR" | "RL");
        let lane = |node: &Node| {
            if horizontal {
                112
            } else {
                (node.width() + 48).max(gap * 2)
            }
        };
        let mut span = 0;
        let mut depth = 12;
        let spacing = if horizontal { gap } else { 88 };
        for rank in 0..=last {
            let layer = self.nodes.iter().filter(|node| node.rank == rank);
            let breadth = layer.clone().map(lane).sum::<i32>();
            let size = if horizontal {
                layer.map(Node::width).max()?
            } else {
                68
            };
            span = span.max(breadth);
            let mut offset = -breadth / 2;
            // A shared rail must not imply connections between unrelated nodes.
            let mut edges = self
                .edges
                .iter()
                .filter(|e| self.nodes[e.from].rank == rank);
            let rail = edges.next().and_then(|first| {
                (first.label.is_empty()
                    && edges
                        .clone()
                        .all(|e| e.label.is_empty() && e.arrow == first.arrow)
                    && (edges.clone().all(|e| e.from == first.from)
                        || edges.all(|e| e.to == first.to)))
                .then_some(depth + size + spacing / 2)
            });
            for node in self.nodes.iter_mut().filter(|node| node.rank == rank) {
                node.x = depth + size / 2;
                node.rail = rail;
                node.y = offset + lane(node) / 2;
                offset += lane(node);
            }
            depth += size + spacing;
        }
        depth += 12 - spacing;
        for node in &mut self.nodes {
            if matches!(direction, "BT" | "RL") {
                node.x = depth - node.x;
                node.rail = node.rail.map(|mid| depth - mid);
            }
            node.y += span / 2;
            if !horizontal {
                std::mem::swap(&mut node.x, &mut node.y);
            }
        }
        Some(if horizontal {
            (depth, span)
        } else {
            (span, depth)
        })
    }
}

fn text(svg: &mut String, x: i32, y: i32, label: &str) {
    let _ = write!(svg, "<text x='{x}' y='{y}'>");
    for c in label.chars() {
        match c {
            '<' => svg.push_str("&lt;"),
            '>' => svg.push_str("&gt;"),
            '&' => svg.push_str("&amp;"),
            _ => svg.push(c),
        }
    }
    svg.push_str("</text>");
}

pub(super) fn render(source: &str) -> Option<(String, i32)> {
    let mut lines = source
        .lines()
        .map(str::trim)
        .filter(|s| !s.starts_with("%%"))
        .flat_map(|line| line.split(';'))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let header = lines.next()?;
    let sequence = header == "sequenceDiagram";
    let mut graph = Graph::default();
    let direction = if sequence {
        header
    } else {
        let mut parts = header.split_whitespace();
        if !matches!(parts.next()?, "graph" | "flowchart") {
            return None;
        }
        let direction = parts.next()?;
        if parts.next().is_some() || !matches!(direction, "LR" | "RL" | "TD" | "TB" | "BT") {
            return None;
        }
        direction
    };
    for line in lines {
        if sequence {
            graph.sequence(line)?;
        } else {
            graph.flow(line)?;
        }
    }
    let gap = graph
        .edges
        .iter()
        .map(|e| e.label.width() as i32 * 9 + 32)
        .max()
        .unwrap_or(0)
        .max(60);
    let width = graph
        .nodes
        .iter()
        .map(Node::width)
        .max()?
        .max(if sequence { gap } else { 0 });
    let (w, h) = graph.layout(direction, width, gap)?;
    if w.max(h) > 2560 {
        return None;
    }
    let mut svg = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='{w}' height='{h}' font-family='Lilex' font-size='15' text-anchor='middle'><defs><marker id='arrow' markerUnits='userSpaceOnUse' markerWidth='12' markerHeight='12' refX='11' refY='6' orient='auto'><path d='M0 0L11 6L0 12Z' class='arrow'/></marker></defs>"
    );
    for node in &graph.nodes {
        let (x, y) = (node.x, node.y);
        let width = node.width();
        let half = width / 2;
        if sequence {
            let _ = write!(
                svg,
                "<path d='M{x} 52V{h}' class='line' stroke-dasharray='4 4'/>"
            );
        }
        svg.push_str("<g class='node' stroke-width='1'>");
        if node.shape == Shape::Decision {
            let _ = write!(
                svg,
                "<path d='M{x} {}l{half} 34 -{half} 34 -{half} -34Z'/>",
                y - 34
            );
        } else {
            let radius = if node.shape == Shape::Round { 30 } else { 0 };
            let height = if sequence { 40 } else { 60 };
            let _ = write!(
                svg,
                "<rect x='{}' y='{}' width='{width}' height='{height}' rx='{radius}'/>",
                x - half,
                y - height / 2
            );
        }
        svg.push_str("</g>");
        text(&mut svg, x, y + 5, node.label);
    }
    for (i, edge) in graph.edges.iter().enumerate() {
        let a = &graph.nodes[edge.from];
        let b = &graph.nodes[edge.to];
        let (mut x, mut y, mut u, mut v) = (a.x, a.y, b.x, b.y);
        let horizontal = sequence || matches!(direction, "LR" | "RL");
        if sequence {
            y = 92 + i as i32 * 48;
            v = y;
        } else if horizontal {
            let sign = (u - x).signum();
            x += sign * (a.width() / 2);
            u -= sign * (b.width() / 2);
        } else {
            let height = |n: &Node| if n.shape == Shape::Decision { 34 } else { 30 };
            let sign = (v - y).signum();
            y += sign * height(a);
            v -= sign * height(b);
        }
        let (mx, my) = ((x + u) / 2, (y + v) / 2);
        let (p, q, r, s) = if horizontal {
            (mx, y, mx, v)
        } else {
            (x, my, u, my)
        };
        let stroke = if edge.arrow == "==>" { 3 } else { 1 };
        let _ = write!(svg, "<path d='M{x} {y}");
        if let Some(mid) = a.rail {
            if horizontal {
                let _ = write!(svg, "H{mid}V{v}H{u}");
            } else {
                let _ = write!(svg, "V{mid}H{u}V{v}");
            }
        } else {
            let _ = write!(svg, "C{p} {q} {r} {s} {u} {v}");
        }
        let _ = write!(svg, "' fill='none' class='line' stroke-width='{stroke}'");
        if edge.arrow != "---" {
            svg.push_str(" marker-end='url(#arrow)'");
        }
        if edge.arrow == "-.->" || (sequence && edge.arrow.starts_with("--")) {
            svg.push_str(" stroke-dasharray='5 4'");
        }
        svg.push_str("/>");
        if !edge.label.is_empty() {
            let width = edge.label.width() as i32 * 9 + 10;
            let center = if sequence { my - 15 } else { my };
            let _ = write!(
                svg,
                "<rect x='{}' y='{}' width='{width}' height='21' rx='4' class='label'/>",
                mx - width / 2,
                center - 11
            );
            text(&mut svg, mx, center + 5, edge.label);
        }
    }
    svg.push_str("</svg>");
    (svg.len() <= MAX_SVG_BYTES).then_some((svg, h))
}
