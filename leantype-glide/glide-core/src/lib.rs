//! LeanType glide typing.
//!
//! * [`dict`]: the `.lgd` swipe dictionary (contiguous trie, memory-mapped, built offline or on the device).
//! * [`engine`]: Wisp's swipe decoder (letter-visit check, banded DTW, personal swipe style, word-before context)
//!   fed by a three-phase search over that trie (the Glissando idea): trie feasibility walk, monotonic alignment
//!   shortlist, then Wisp's exact scorer.

pub mod dict;
pub mod engine;
pub mod suggest;
