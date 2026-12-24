//! nscripter-formats — pure data-format parsers for the NScripter engine family.
//!
//! The format-module contract: byte slices in, structured data out, zero
//! presentation dependencies, zero host contact, deterministic results.
//!
//! Contents:
//! - [`script`]: XOR-0x84 `nscript.dat` container decode/encode.
//! - [`nsa`]: the classic NSA/SAR archive format (one format with a 0/1/2-byte
//!   leading-pad parameter, per the phase-0 census container truth).
//! - [`spb`]: the SPB custom-LZ bitmap decompression (Tsuki arc8, 33 BMPs).
//! - [`nbz`]: NBZ bzip2 payload decompression (Narcissu, 89 BMPs).

pub mod nbz;
pub mod nsa;
pub mod script;
pub mod spb;
