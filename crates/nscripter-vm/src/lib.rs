//! nscripter-vm — the NScripter script execution core.
//!
//! The center of gravity of the engine: byte-offset-faithful script handling
//! (positions are byte offsets into the decoded script buffer, matching the
//! reference engine's save/kidoku coupling), the readToken/readStr/readInt
//! lexer family with exact semantics, and the interpreter core covering the
//! census 99% command set.
//!
//! Clean-room note: semantics are reimplemented from the documented public
//! command references plus the behavioral specification in the kotohako
//! patch series. The reference implementation's runtime behavior is the
//! oracle — no GPL source is copied.

pub mod arrays;
pub mod exec;
pub mod lexer;
pub mod script_model;
pub mod transcript;
pub mod vars;
pub mod visual_sink;
