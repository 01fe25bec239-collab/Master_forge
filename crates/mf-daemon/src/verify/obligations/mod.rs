//! The list of checks of a design, their keys and their states.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Token,
    Compose,
}

#[derive(Clone, Debug)]
pub struct Node {
    pub id: String,
    pub kind: Kind,
    pub input: u32,
    pub output: u32,
    pub children: Vec<Node>,
}
impl Node {
    pub fn new(id: &str, kind: Kind, input: u32, output: u32, children: Vec<Node>) -> Self {
        Self {
            id: id.into(),
            kind,
            input,
            output,
            children,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Route {
    Finite,
    Kernel,
}

#[derive(Debug)]
pub struct Obligation {
    pub route: Route,
    pub deps: Vec<String>,
    pub edge: Option<(u32, u32)>,
}
#[derive(Default, Debug)]
pub struct ObligationGraph {
    checks: BTreeMap<String, Obligation>,
}
impl ObligationGraph {
    pub fn checks(&self) -> &BTreeMap<String, Obligation> {
        &self.checks
    }
    fn visit(&mut self, n: &Node) -> Result<(String, String), &'static str> {
        let mut deps = vec![];
        let mut flow = vec![];
        for child in &n.children {
            let (shape, causal) = self.visit(child)?;
            deps.push(shape);
            flow.push(causal);
        }
        let (shape, rule, edge) = match (n.kind, n.children.as_slice()) {
            (Kind::Token, []) => ("shape", "causality", None),
            (Kind::Compose, [a, b]) => (
                "edge_width",
                "flow_class_compose",
                Some((a.output, b.input)),
            ),
            _ => return Err("Check the number of children"),
        };
        let shape = format!("{}/{shape}", n.id);
        let rule = format!("{}.out/{rule}", n.id);
        if self
            .checks
            .insert(
                shape.clone(),
                Obligation {
                    route: Route::Finite,
                    deps,
                    edge,
                },
            )
            .is_some()
        {
            return Err("Give each occurrence a distinct name");
        }
        flow.insert(0, shape.clone());
        self.checks.insert(
            rule.clone(),
            Obligation {
                route: Route::Kernel,
                deps: flow,
                edge: None,
            },
        );
        Ok((shape, rule))
    }
}

pub fn generate(root: &Node) -> Result<ObligationGraph, &'static str> {
    let mut g = ObligationGraph::default();
    g.visit(root)?;
    Ok(g)
}
