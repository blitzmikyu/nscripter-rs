//! Variable families: `%n` integers, `$n` strings, `?n[...]` arrays,
//! numalias/stralias resolution, and the globalon border.
//!
//! The reference engine sizes `%` variables dynamically (variable data grows
//! on first access) with a `global_variable_border` splitting per-save vs
//! global (gloval.sav) storage. Strings are byte strings in the script's
//! encoding.

use std::collections::HashMap;

/// Default sizing: the reference engine uses 4096+ variable slots in practice.
/// We grow dynamically — access never fails, unset variables read as 0/empty.
#[derive(Clone)]
pub struct Variables {
    pub ints: Vec<i32>,
    pub strs: HashMap<i32, Vec<u8>>,
    /// Aliases are resolved at define time into plain variable numbers, so
    /// the runtime tables are name-free. These maps serve the define parser.
    pub num_alias: HashMap<String, i32>,
    pub str_alias: HashMap<String, Vec<u8>>,
    /// Variables with index >= this are "global" (persist across playthroughs
    /// in gloval.sav). Set by `globalon` define semantics: the reference
    /// engine uses 200 as the default border... actually the border is set
    /// where `globalon` appears: variables numbered >= the highest numalias
    /// seen become global. Honest model: border recorded at define time.
    pub global_border: i32,
    /// intlimit constraints: var -> (min, max), clamped on write.
    pub int_limits: HashMap<i32, (i32, i32)>,
}

impl Variables {
    pub fn new() -> Variables {
        Variables {
            ints: vec![0; 4096],
            strs: HashMap::new(),
            num_alias: HashMap::new(),
            str_alias: HashMap::new(),
            global_border: i32::MAX,
            int_limits: HashMap::new(),
        }
    }

    fn grow(&mut self, no: i32) {
        if no >= 0 && no as usize >= self.ints.len() {
            self.ints.resize(no as usize + 256, 0);
        }
    }

    pub fn get_int(&mut self, no: i32) -> i32 {
        if no < 0 {
            return 0;
        }
        self.grow(no);
        self.ints[no as usize]
    }

    pub fn set_int(&mut self, no: i32, val: i32) {
        if no < 0 {
            return;
        }
        self.grow(no);
        let v = if let Some(&(min, max)) = self.int_limits.get(&no) {
            val.clamp(min, max)
        } else {
            val
        };
        self.ints[no as usize] = v;
    }

    pub fn get_str(&self, no: i32) -> &[u8] {
        self.strs.get(&no).map(|v| v.as_slice()).unwrap_or(b"")
    }

    pub fn set_str(&mut self, no: i32, val: &[u8]) {
        if val.is_empty() {
            self.strs.remove(&no);
        } else {
            self.strs.insert(no, val.to_vec());
        }
    }

    /// Resolve a numalias name to its variable number.
    pub fn resolve_num_alias(&self, name: &str) -> Option<i32> {
        self.num_alias.get(&name.to_ascii_lowercase()).copied()
    }

    pub fn resolve_str_alias(&self, name: &str) -> Option<&[u8]> {
        self.str_alias
            .get(&name.to_ascii_lowercase())
            .map(|v| v.as_slice())
    }
}

/// Multi-dimensional integer arrays declared with `dim ?no[d1][d2]...`.
/// The reference engine stores dims as size+1 (index range 0..=dim inclusive)
/// and errors on out-of-range access. We reproduce that sizing exactly —
/// scripts can and do rely on the inclusive bound.
#[derive(Clone)]
pub struct Arrays {
    pub tables: HashMap<i32, ArrayTable>,
}

#[derive(Clone)]
pub struct ArrayTable {
    /// Declared dimension bounds (as written in dim, inclusive indexing).
    pub dims: Vec<i32>,
    pub data: Vec<i32>,
}

impl Arrays {
    pub fn new() -> Arrays {
        Arrays {
            tables: HashMap::new(),
        }
    }

    pub fn declare(&mut self, no: i32, dims: Vec<i32>) {
        let mut total = 1usize;
        for &d in &dims {
            total *= (d as usize) + 1;
        }
        self.tables.insert(
            no,
            ArrayTable {
                dims,
                data: vec![0; total],
            },
        );
    }

    fn index(table: &ArrayTable, indices: &[i32], offset: i32) -> Option<usize> {
        // Reference semantics: row-major over inclusive bounds; out-of-range
        // access is an engine error in the original — here we saturate to
        // None and let the caller decide (corpus scripts stay in range).
        let mut dim = 0i64;
        for (i, &bound) in table.dims.iter().enumerate() {
            let idx = indices.get(i).copied().unwrap_or(0);
            if idx < 0 || idx > bound {
                return None;
            }
            dim = dim * (bound as i64 + 1) + idx as i64;
        }
        let last = table.dims.len() - 1;
        if indices.len() < table.dims.len() {
            // under-indexed access reads element 0 of remaining dims
        }
        let _ = last;
        let flat = dim + offset as i64;
        if flat < 0 || flat as usize >= table.data.len() {
            return None;
        }
        Some(flat as usize)
    }

    pub fn get(&self, no: i32, indices: &[i32], offset: i32) -> Option<i32> {
        let table = self.tables.get(&no)?;
        let idx = Self::index(table, indices, offset)?;
        Some(table.data[idx])
    }

    pub fn set(&mut self, no: i32, indices: &[i32], offset: i32, val: i32) {
        if let Some(table) = self.tables.get_mut(&no) {
            if let Some(idx) = Self::index(table, indices, offset) {
                table.data[idx] = val;
            }
        }
    }
}
