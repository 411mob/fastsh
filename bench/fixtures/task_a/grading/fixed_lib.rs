// Derived from fastsh (https://github.com/QwinkleTee/fastsh), src/digest.rs. MIT License.

pub fn fence_marker(line: &str) -> Option<(u8, usize)> {
    let trimmed = line.trim_start_matches(' ');
    let indent = line.len() - trimmed.len();
    if indent > 3 { return None; }
    let first = *trimmed.as_bytes().first()?;
    if first != b'`' && first != b'~' { return None; }
    let count = trimmed.bytes().take_while(|&b| b == first).count();
    if count >= 3 { Some((first, count)) } else { None }
}

#[derive(Default, Clone, Debug)]
pub struct FenceTracker { active: Option<(u8, usize)> }

impl FenceTracker {
    pub fn feed_line(&mut self, line: &str) -> bool {
        let clean = line.trim_end_matches('\r');
        if let Some((fc, flen)) = self.active {
            if let Some((c, len)) = fence_marker(clean) {
                let after = clean.trim_start_matches(' ')[len..].trim();
                if c == fc && len >= flen && after.is_empty() { self.active = None; }
            }
            return true;
        }
        if let Some((fc, flen)) = fence_marker(clean) {
            if fc == b'`' && clean.trim_start_matches(' ')[flen..].contains('`') { return false; }
            self.active = Some((fc, flen));
            return true;
        }
        false
    }
    pub fn closing_fence(&self) -> Option<String> {
        self.active.map(|(fc, flen)| std::iter::repeat(fc as char).take(flen).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::FenceTracker;
    #[test] fn same_length_closes() { let mut t=FenceTracker::default(); t.feed_line("```"); t.feed_line("```"); assert!(!t.feed_line("after")); }
    #[test] fn two_backticks_do_not_close() { let mut t=FenceTracker::default(); t.feed_line("```"); t.feed_line("``"); assert!(t.feed_line("inside")); }
    #[test] fn tilde_closes() { let mut t=FenceTracker::default(); t.feed_line("~~~"); t.feed_line("~~~"); assert!(!t.feed_line("after")); }
    #[test] fn indented_four_is_not_fence() { let mut t=FenceTracker::default(); assert!(!t.feed_line("    ```")); }
}
