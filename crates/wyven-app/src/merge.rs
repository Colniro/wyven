//! Merge conflicts in a file: the blocks git writes between `<<<<<<<` and `>>>>>>>`, and what
//! choosing a side turns them into.
//!
//! ```text
//! <<<<<<< HEAD            ← start: "current" (your branch)
//! your lines
//! ||||||| base            ← optional (merge.conflictStyle = diff3 / zdiff3)
//! the common ancestor
//! =======                 ← mid
//! their lines             ← "incoming"
//! >>>>>>> feature         ← end
//! ```

use wyven_buffer::Rope;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Conflict {
    /// Lines (0-based) of the markers.
    pub start: usize,
    pub base: Option<usize>,
    pub mid: usize,
    pub end: usize,
    /// What git wrote after the markers (`HEAD`, a branch or commit).
    pub current_label: String,
    pub incoming_label: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    Current,
    Incoming,
    /// Current, then incoming.
    Both,
}

/// What a line of a conflict is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Part {
    Marker,
    Current,
    Base,
    Incoming,
}

/// The title of the row above a conflict and the char columns of its three choices.
pub const ACTIONS: &str = "Accept Current  |  Accept Incoming  |  Accept Both";

fn marker(line: &str, m: &str) -> Option<String> {
    let rest = line.strip_prefix(m)?;
    if rest.is_empty() || rest.starts_with([' ', '\r', '\n']) {
        Some(rest.trim().to_string())
    } else {
        None
    }
}

/// All conflicts in a text (blocks that are not closed are ignored).
pub fn find(rope: &Rope) -> Vec<Conflict> {
    // Quick way out: most files have none.
    if rope.len_chars() > 20_000_000 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let mut open: Option<(usize, String)> = None;
    let mut base = None;
    let mut mid = None;
    for (i, line) in rope.lines().enumerate() {
        // Markers are at the start of a line: look at the first characters only.
        let head: String = line.chars().take(8).collect();
        if !head.starts_with(['<', '|', '=', '>']) {
            continue;
        }
        let text: String = line.chars().take(400).collect();
        if let Some(label) = marker(&text, "<<<<<<<") {
            open = Some((i, label));
            base = None;
            mid = None;
        } else if open.is_some() && mid.is_none() && marker(&text, "|||||||").is_some() {
            base = Some(i);
        } else if open.is_some() && mid.is_none() && marker(&text, "=======").is_some_and(|l| l.is_empty()) {
            mid = Some(i);
        } else if let (Some((start, current_label)), Some(m)) = (&open, mid)
            && let Some(label) = marker(&text, ">>>>>>>")
        {
            out.push(Conflict { start: *start, base, mid: m, end: i, current_label: current_label.clone(), incoming_label: label });
            open = None;
        }
    }
    out
}

impl Conflict {
    pub fn part(&self, line: usize) -> Option<Part> {
        if line < self.start || line > self.end {
            return None;
        }
        Some(if line == self.start || line == self.mid || line == self.end || Some(line) == self.base {
            Part::Marker
        } else if line > self.mid {
            Part::Incoming
        } else if self.base.is_some_and(|b| line > b) {
            Part::Base
        } else {
            Part::Current
        })
    }

    /// The char range the whole block covers (with the line break after `>>>>>>>`).
    pub fn range(&self, rope: &Rope) -> (usize, usize) {
        let end = if self.end + 1 < rope.len_lines() { rope.line_to_char(self.end + 1) } else { rope.len_chars() };
        (rope.line_to_char(self.start), end)
    }

    fn lines(rope: &Rope, from: usize, to: usize) -> String {
        if from >= to {
            return String::new();
        }
        rope.slice(rope.line_to_char(from)..rope.line_to_char(to)).to_string()
    }

    /// The text that replaces the block.
    pub fn resolved(&self, rope: &Rope, how: Resolution) -> String {
        let current = Self::lines(rope, self.start + 1, self.base.unwrap_or(self.mid));
        let incoming = Self::lines(rope, self.mid + 1, self.end);
        let mut text = match how {
            Resolution::Current => current,
            Resolution::Incoming => incoming,
            Resolution::Both => current + &incoming,
        };
        // The last line of the file had no line break after `>>>>>>>`: none after the text.
        let (_, end) = self.range(rope);
        if end == rope.len_chars() && !rope.line(self.end).to_string().ends_with('\n') {
            while text.ends_with(['\n', '\r']) {
                text.pop();
            }
        }
        text
    }
}

/// The choice under char column `col` of the actions row (`None`: between them).
pub fn action_at(col: usize) -> Option<Resolution> {
    let mut start = 0;
    for (i, part) in ACTIONS.split("  |  ").enumerate() {
        let end = start + part.chars().count();
        if col >= start && col < end {
            return Some([Resolution::Current, Resolution::Incoming, Resolution::Both][i]);
        }
        start = end + 5;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "a\n<<<<<<< HEAD\nmine\n=======\ntheirs 1\ntheirs 2\n>>>>>>> feature\nb\n";

    #[test]
    fn finds_blocks_and_parts() {
        let r = Rope::from_str(TEXT);
        let c = find(&r);
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].start, c[0].mid, c[0].end), (1, 3, 6));
        assert_eq!((c[0].current_label.as_str(), c[0].incoming_label.as_str()), ("HEAD", "feature"));
        assert_eq!(c[0].part(2), Some(Part::Current));
        assert_eq!(c[0].part(4), Some(Part::Incoming));
        assert_eq!(c[0].part(6), Some(Part::Marker));
        assert_eq!(c[0].part(7), None);
        // diff3 style with the common ancestor.
        let r = Rope::from_str("<<<<<<< ours\nx\n||||||| base\no\n=======\ny\n>>>>>>> theirs\n");
        let c = find(&r);
        assert_eq!((c[0].base, c[0].part(1), c[0].part(3)), (Some(2), Some(Part::Current), Some(Part::Base)));
        // Not markers: longer runs, an unclosed block.
        assert!(find(&Rope::from_str("<<<<<<<< x\n=======\n>>>>>>> y\n")).is_empty());
        assert!(find(&Rope::from_str("<<<<<<< x\n=======\nno end\n")).is_empty());
    }

    #[test]
    fn choosing_a_side() {
        let r = Rope::from_str(TEXT);
        let c = &find(&r)[0];
        let apply = |how| {
            let (s, e) = c.range(&r);
            let mut r2 = r.clone();
            r2.remove(s..e);
            r2.insert(s, &c.resolved(&r, how));
            r2.to_string()
        };
        assert_eq!(apply(Resolution::Current), "a\nmine\nb\n");
        assert_eq!(apply(Resolution::Incoming), "a\ntheirs 1\ntheirs 2\nb\n");
        assert_eq!(apply(Resolution::Both), "a\nmine\ntheirs 1\ntheirs 2\nb\n");
        // CRLF stays, and no line break is added at the end of a file without one.
        let r = Rope::from_str("<<<<<<< HEAD\r\nx\r\n=======\r\ny\r\n>>>>>>> b");
        assert_eq!(find(&r)[0].resolved(&r, Resolution::Incoming), "y");
    }

    #[test]
    fn actions_row_columns() {
        assert_eq!(action_at(0), Some(Resolution::Current));
        assert_eq!(action_at(13), Some(Resolution::Current));
        assert_eq!(action_at(14), None);
        assert_eq!(action_at(19), Some(Resolution::Incoming));
        assert_eq!(action_at(ACTIONS.len() - 1), Some(Resolution::Both));
    }
}
