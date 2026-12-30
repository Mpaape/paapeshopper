//! The tree of a screen, as `uiautomator` writes it.

use shopper_domain::devices::Need;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    /// `[left,top][right,bottom]`.
    fn parse(text: &str) -> Option<Self> {
        let mut numbers = text
            .split(|c: char| !(c.is_ascii_digit() || c == '-'))
            .filter(|part| !part.is_empty())
            .map(str::parse);
        let mut next = || numbers.next()?.ok();
        Some(Self {
            left: next()?,
            top: next()?,
            right: next()?,
            bottom: next()?,
        })
    }

    pub fn width(self) -> i32 {
        self.right - self.left
    }

    pub fn height(self) -> i32 {
        self.bottom - self.top
    }

    pub fn center(self) -> (i32, i32) {
        ((self.left + self.right) / 2, (self.top + self.bottom) / 2)
    }

    pub fn moved(self, down: i32) -> Self {
        Self {
            top: self.top + down,
            bottom: self.bottom + down,
            ..self
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Node {
    pub class: String,
    /// What comes after `id/` in the resource name.
    pub id: String,
    pub package: String,
    pub text: String,
    /// What the application tells a screen reader: amounts come in words.
    pub described: String,
    pub rect: Rect,
    /// The names of the nodes this one is in.
    pub within: Vec<String>,
    /// Where its subtree ends in the list of nodes.
    end: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Screen {
    /// In the order of the document: a node comes before what it holds.
    pub nodes: Vec<Node>,
}

/// One space where the application has invisible or special ones.
fn clean(text: &str) -> String {
    text.split(|c: char| {
        c.is_whitespace() || matches!(c, '\u{feff}' | '\u{200b}'..='\u{200f}' | '\u{2060}')
    })
    .filter(|part| !part.is_empty())
    .collect::<Vec<_>>()
    .join(" ")
}

impl Screen {
    /// Reads the answer of `uiautomator`, which writes its own words after
    /// the document. `None` when there is no whole tree in it.
    pub fn parse(answer: &str) -> Option<Self> {
        const END: &str = "</hierarchy>";
        let start = answer.find("<hierarchy")?;
        let end = answer.rfind(END)? + END.len();
        let document = roxmltree::Document::parse(answer.get(start..end)?).ok()?;
        let mut screen = Self::default();
        for child in document.root_element().children() {
            screen.add(child, &[]);
        }
        (!screen.nodes.is_empty()).then_some(screen)
    }

    fn add(&mut self, element: roxmltree::Node<'_, '_>, within: &[String]) {
        if !element.is_element() {
            return;
        }
        let value = |name: &str| element.attribute(name).unwrap_or_default();
        let id = value("resource-id");
        let id = id.rsplit_once('/').map_or(id, |(_, last)| last);
        let rect = Rect::parse(value("bounds")).unwrap_or_default();
        // A page in a browser tells of what is out of the screen as well, with
        // no place: only what can be seen is read.
        let at = (rect.width() > 0 && rect.height() > 0).then(|| {
            self.nodes.push(Node {
                class: value("class")
                    .rsplit('.')
                    .next()
                    .unwrap_or_default()
                    .to_owned(),
                id: id.to_owned(),
                package: value("package").to_owned(),
                text: clean(value("text")),
                described: clean(value("content-desc")),
                rect,
                within: within.to_vec(),
                end: 0,
            });
            self.nodes.len() - 1
        });
        let mut inside = within.to_vec();
        if !id.is_empty() {
            inside.push(id.to_owned());
        }
        for child in element.children() {
            self.add(child, &inside);
        }
        if let Some(at) = at {
            self.nodes[at].end = self.nodes.len();
        }
    }

    /// The nodes inside the one at `at`, without itself.
    pub fn inside(&self, at: usize) -> &[Node] {
        &self.nodes[at + 1..self.nodes[at].end]
    }

    pub fn is_of(&self, package: &str) -> bool {
        self.nodes.iter().any(|node| node.package == package)
    }
}

/// Why the device cannot go on, or what went wrong on the way to it.
#[derive(Debug)]
pub enum Trouble {
    /// Only a person can solve it.
    Need(Need),
    /// The shop does not need this work any more.
    Stop,
    Failed(anyhow::Error),
}

impl From<anyhow::Error> for Trouble {
    fn from(error: anyhow::Error) -> Self {
        Self::Failed(error)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tree_is_read_past_what_the_tool_writes_around_it() {
        let answer = "<?xml version='1.0'?><hierarchy rotation=\"0\"><node class=\"android.view.View\" \
            resource-id=\"org.example:id/card\" bounds=\"[0,10][100,200]\" package=\"org.example\" text=\"\" content-desc=\"\">\
            <node class=\"android.widget.TextView\" bounds=\"[5,20][90,40]\" text=\"R$\u{a0}\u{feff}75,66\" content-desc=\"\"/>\
            <node class=\"android.widget.TextView\" bounds=\"[0,0][0,0]\" text=\"R$ 9\"/></node>\
            </hierarchy>UI hierchary dumped to: /dev/tty";
        let screen = Screen::parse(answer).unwrap();
        assert_eq!(screen.nodes[0].id, "card");
        assert_eq!(screen.inside(0).len(), 1);
        assert_eq!(screen.nodes[1].text, "R$ 75,66");
        assert_eq!(screen.nodes[1].within, ["card"]);
        assert_eq!(screen.nodes[1].rect.center(), (47, 30));
        assert!(Screen::parse("ERROR: null root node returned").is_none());
        assert!(Screen::parse("<hierarchy><node").is_none());
    }
}
