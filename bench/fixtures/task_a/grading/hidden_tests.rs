use fence_crate::FenceTracker;
#[test] fn longer_backticks_close() { let mut t=FenceTracker::default(); t.feed_line("```"); t.feed_line("````"); assert!(!t.feed_line("after")); }
#[test] fn longer_tildes_close() { let mut t=FenceTracker::default(); t.feed_line("~~~"); t.feed_line("~~~~~"); assert!(!t.feed_line("after")); }
#[test] fn shorter_does_not_close() { let mut t=FenceTracker::default(); t.feed_line("````"); t.feed_line("```"); assert!(t.feed_line("inside")); }
#[test] fn other_marker_does_not_close() { let mut t=FenceTracker::default(); t.feed_line("```"); t.feed_line("~~~~"); assert!(t.feed_line("inside")); }
#[test] fn trailing_text_does_not_close() { let mut t=FenceTracker::default(); t.feed_line("```"); t.feed_line("```` x"); assert!(t.feed_line("inside")); }
