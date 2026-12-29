#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]
//! What each name in a Nitpick program refers to.
//!
//! [`FileNames`] reads one file: its declarations with the scope each can be
//! used in, its imports, and every other place a name is written.
//! [`Project`] follows names between files and through types, for going to a
//! definition, listing references, renaming, completion and call signatures.

mod editor;
mod file;
mod move_file;
mod project;
mod rename;
mod rival;
mod store;
mod types;
mod unused;

pub use crate::editor::{
    Candidate, Coloured, Completion, Description, Editor, Entry, Found, Kind, Signature,
};
pub use crate::file::{
    Binding, Decl, DeclKind, FileNames, Import, Role, Scope, ScopeKind, Source, Span, Taken, Use,
};
pub use crate::move_file::{apply_edits, plan_file_moves, FileEdit};
pub use crate::project::{normalise, prelude, Call, Files, Meaning, Members, Project, Target};
pub use crate::rename::{Place, Reach};
pub use crate::store::{Listing, OpenFiles, Store, Symbol, View};
pub use crate::types::Type;
