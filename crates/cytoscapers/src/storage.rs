//! Internal slot tables, dense columnar storage, class interning, and typed columns.

use std::collections::{BTreeMap, HashMap};

use crate::error::GraphError;
use crate::value::{TypedColumnRef, Value};

/// Entry in a generational slot table.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SlotEntry {
    pub(crate) generation: u32,
    pub(crate) row: Option<u32>,
    pub(crate) detached: bool,
}

/// Maps stable slot indices + generation counters to dense row indices.
#[derive(Debug, Clone, Default)]
pub(crate) struct SlotTable {
    entries: Vec<SlotEntry>,
    free: Vec<u32>,
}

impl SlotTable {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn from_dense(len: usize) -> Self {
        let mut entries = Vec::with_capacity(len);
        for row in 0..len {
            entries.push(SlotEntry {
                generation: 0,
                row: Some(row as u32),
                detached: false,
            });
        }
        Self {
            entries,
            free: Vec::new(),
        }
    }

    pub(crate) fn alloc(&mut self, row: u32) -> (u32, u32) {
        if let Some(slot) = self.free.pop() {
            let entry = &mut self.entries[slot as usize];
            debug_assert!(entry.row.is_none() && !entry.detached);
            entry.row = Some(row);
            (slot, entry.generation)
        } else {
            let slot = self.entries.len() as u32;
            self.entries.push(SlotEntry {
                generation: 0,
                row: Some(row),
                detached: false,
            });
            (slot, 0)
        }
    }

    pub(crate) fn retire(&mut self, slot: u32) {
        let entry = &mut self.entries[slot as usize];
        debug_assert!(entry.row.is_some());
        entry.row = None;
        entry.detached = false;
        entry.generation = entry.generation.wrapping_add(1);
        self.free.push(slot);
    }

    /// Reversibly detaches an active slot: clears its dense row while keeping its
    /// generation reserved so saved handles stay identifiable as detached and
    /// return with identical identity on restore.
    pub(crate) fn detach(&mut self, slot: u32) {
        let entry = &mut self.entries[slot as usize];
        debug_assert!(entry.row.is_some() && !entry.detached);
        entry.row = None;
        entry.detached = true;
    }

    /// Re-attaches a detached slot to a newly allocated dense `row`, keeping its
    /// exact `(slot, generation)` identity intact.
    pub(crate) fn restore(&mut self, slot: u32, row: u32) {
        let entry = &mut self.entries[slot as usize];
        debug_assert!(entry.row.is_none() && entry.detached);
        entry.row = Some(row);
        entry.detached = false;
    }

    /// Permanently retires a detached slot when its undo batch is discarded.
    pub(crate) fn discard_detached(&mut self, slot: u32) {
        let entry = &mut self.entries[slot as usize];
        debug_assert!(entry.row.is_none() && entry.detached);
        entry.detached = false;
        entry.generation = entry.generation.wrapping_add(1);
        self.free.push(slot);
    }

    #[inline]
    pub(crate) fn is_detached(&self, slot: u32, generation: u32) -> bool {
        self.entries
            .get(slot as usize)
            .is_some_and(|e| e.generation == generation && e.detached)
    }

    #[inline]
    pub(crate) fn set_row(&mut self, slot: u32, row: u32) {
        self.entries[slot as usize].row = Some(row);
    }

    #[inline]
    pub(crate) fn resolve(&self, slot: u32, generation: u32) -> Option<usize> {
        let entry = self.entries.get(slot as usize)?;
        if entry.generation == generation {
            entry.row.map(|r| r as usize)
        } else {
            None
        }
    }

    #[inline]
    pub(crate) fn generation(&self, slot: u32) -> u32 {
        self.entries[slot as usize].generation
    }

    #[inline]
    pub(crate) fn row_of_active_slot(&self, slot: u32) -> Option<usize> {
        self.entries
            .get(slot as usize)
            .and_then(|entry| entry.row.map(|r| r as usize))
    }
}

/// Interns CSS-like class names into compact integer identifiers.
#[derive(Debug, Clone, Default)]
pub(crate) struct ClassInterner {
    names: Vec<String>,
    by_name: HashMap<String, u32>,
}

impl ClassInterner {
    pub(crate) fn intern(&mut self, name: &str) -> u32 {
        if let Some(&id) = self.by_name.get(name) {
            return id;
        }
        let id = self.names.len() as u32;
        self.names.push(name.to_owned());
        self.by_name.insert(name.to_owned(), id);
        id
    }

    #[inline]
    pub(crate) fn get(&self, name: &str) -> Option<u32> {
        self.by_name.get(name).copied()
    }

    #[inline]
    pub(crate) fn name(&self, id: u32) -> &str {
        &self.names[id as usize]
    }
}

/// Per-element class membership combining O(1) bitset lookups for the first 64
/// classes with preserved insertion order for round trips.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ClassSet {
    low_bits: u64,
    ordered: Vec<u32>,
}

impl ClassSet {
    #[inline]
    pub(crate) fn contains(&self, class_id: u32) -> bool {
        if class_id < 64 {
            (self.low_bits & (1u64 << class_id)) != 0
        } else {
            self.ordered.contains(&class_id)
        }
    }

    /// Inserts `class_id`. Returns `true` if the set changed.
    pub(crate) fn insert(&mut self, class_id: u32) -> bool {
        if self.contains(class_id) {
            return false;
        }
        if class_id < 64 {
            self.low_bits |= 1u64 << class_id;
        }
        self.ordered.push(class_id);
        true
    }

    /// Removes `class_id`. Returns `true` if the set changed.
    pub(crate) fn remove(&mut self, class_id: u32) -> bool {
        if !self.contains(class_id) {
            return false;
        }
        if class_id < 64 {
            self.low_bits &= !(1u64 << class_id);
        }
        if let Some(pos) = self.ordered.iter().position(|&id| id == class_id) {
            self.ordered.remove(pos);
        }
        true
    }

    #[inline]
    pub(crate) fn is_empty(&self) -> bool {
        self.ordered.is_empty()
    }

    #[inline]
    pub(crate) fn iter(&self) -> core::slice::Iter<'_, u32> {
        self.ordered.iter()
    }
}

/// Dense typed column aligned with element dense rows.
#[derive(Debug, Clone)]
pub(crate) struct TypedColumn<T> {
    pub(crate) values: Vec<T>,
    pub(crate) present: Vec<bool>,
}

impl<T: Default + Copy> TypedColumn<T> {
    fn new_empty(len: usize) -> Self {
        Self {
            values: vec![T::default(); len],
            present: vec![false; len],
        }
    }

    fn from_dense(values: Vec<T>) -> Self {
        let len = values.len();
        Self {
            values,
            present: vec![true; len],
        }
    }

    fn push_absent(&mut self) {
        self.values.push(T::default());
        self.present.push(false);
    }

    fn swap_remove(&mut self, row: usize) {
        self.values.swap_remove(row);
        self.present.swap_remove(row);
    }

    fn set(&mut self, row: usize, value: T) {
        self.values[row] = value;
        self.present[row] = true;
    }

    fn clear(&mut self, row: usize) {
        self.values[row] = T::default();
        self.present[row] = false;
    }

    fn as_ref(&self) -> TypedColumnRef<'_, T> {
        TypedColumnRef::new(&self.values, &self.present)
    }
}

/// Supported scalar column types.
#[derive(Debug, Clone)]
pub(crate) enum ColumnKind {
    F64(TypedColumn<f64>),
    I64(TypedColumn<i64>),
    U32(TypedColumn<u32>),
    Bool(TypedColumn<bool>),
}

impl ColumnKind {
    fn type_name(&self) -> &'static str {
        match self {
            ColumnKind::F64(_) => "f64",
            ColumnKind::I64(_) => "i64",
            ColumnKind::U32(_) => "u32",
            ColumnKind::Bool(_) => "bool",
        }
    }

    fn push_absent(&mut self) {
        match self {
            ColumnKind::F64(c) => c.push_absent(),
            ColumnKind::I64(c) => c.push_absent(),
            ColumnKind::U32(c) => c.push_absent(),
            ColumnKind::Bool(c) => c.push_absent(),
        }
    }

    fn swap_remove(&mut self, row: usize) {
        match self {
            ColumnKind::F64(c) => c.swap_remove(row),
            ColumnKind::I64(c) => c.swap_remove(row),
            ColumnKind::U32(c) => c.swap_remove(row),
            ColumnKind::Bool(c) => c.swap_remove(row),
        }
    }

    fn clear(&mut self, row: usize) {
        match self {
            ColumnKind::F64(c) => c.clear(row),
            ColumnKind::I64(c) => c.clear(row),
            ColumnKind::U32(c) => c.clear(row),
            ColumnKind::Bool(c) => c.clear(row),
        }
    }
}

/// Collection of dense typed columns aligned with dense rows.
#[derive(Debug, Clone, Default)]
pub(crate) struct ColumnStore {
    columns: BTreeMap<String, ColumnKind>,
    /// Keys whose stored values were heterogeneous (so no typed column is maintained).
    untyped_keys: HashMap<String, ()>,
    len: usize,
}

impl ColumnStore {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    pub(crate) fn with_len(len: usize) -> Self {
        Self {
            columns: BTreeMap::new(),
            untyped_keys: HashMap::new(),
            len,
        }
    }

    pub(crate) fn insert_dense_f64(&mut self, key: String, values: Vec<f64>) {
        debug_assert_eq!(values.len(), self.len);
        self.untyped_keys.remove(&key);
        self.columns
            .insert(key, ColumnKind::F64(TypedColumn::from_dense(values)));
    }

    pub(crate) fn insert_dense_i64(&mut self, key: String, values: Vec<i64>) {
        debug_assert_eq!(values.len(), self.len);
        self.untyped_keys.remove(&key);
        self.columns
            .insert(key, ColumnKind::I64(TypedColumn::from_dense(values)));
    }

    pub(crate) fn push_row(&mut self) {
        self.len += 1;
        for col in self.columns.values_mut() {
            col.push_absent();
        }
    }

    pub(crate) fn extract_row_f64_values(&self, row: usize) -> Vec<(String, f64)> {
        let mut out = Vec::new();
        for (k, kind) in &self.columns {
            if let ColumnKind::F64(c) = kind
                && c.present[row]
            {
                out.push((k.clone(), c.values[row]));
            }
        }
        out
    }

    pub(crate) fn set_f64_value(&mut self, key: &str, row: usize, value: f64) {
        let _ = self.set_typed::<f64>(key, row, value);
    }

    pub(crate) fn swap_remove(&mut self, row: usize) {
        self.len -= 1;
        for col in self.columns.values_mut() {
            col.swap_remove(row);
        }
    }

    pub(crate) fn f64_column(&self, key: &str) -> Option<TypedColumnRef<'_, f64>> {
        match self.columns.get(key)? {
            ColumnKind::F64(c) => Some(c.as_ref()),
            _ => None,
        }
    }

    pub(crate) fn i64_column(&self, key: &str) -> Option<TypedColumnRef<'_, i64>> {
        match self.columns.get(key)? {
            ColumnKind::I64(c) => Some(c.as_ref()),
            _ => None,
        }
    }

    pub(crate) fn u32_column(&self, key: &str) -> Option<TypedColumnRef<'_, u32>> {
        match self.columns.get(key)? {
            ColumnKind::U32(c) => Some(c.as_ref()),
            _ => None,
        }
    }

    pub(crate) fn bool_column(&self, key: &str) -> Option<TypedColumnRef<'_, bool>> {
        match self.columns.get(key)? {
            ColumnKind::Bool(c) => Some(c.as_ref()),
            _ => None,
        }
    }

    #[cfg(feature = "json")]
    pub(crate) fn export_row_missing_keys(
        &self,
        row: usize,
        out: &mut serde_json::Map<String, serde_json::Value>,
    ) {
        for (key, kind) in &self.columns {
            if out.contains_key(key) {
                continue;
            }
            let val = match kind {
                ColumnKind::F64(c) if c.present[row] => {
                    serde_json::Number::from_f64(c.values[row]).map(serde_json::Value::Number)
                }
                ColumnKind::I64(c) if c.present[row] => {
                    Some(serde_json::Value::Number(c.values[row].into()))
                }
                ColumnKind::U32(c) if c.present[row] => {
                    Some(serde_json::Value::Number(c.values[row].into()))
                }
                ColumnKind::Bool(c) if c.present[row] => Some(serde_json::Value::Bool(c.values[row])),
                _ => None,
            };
            if let Some(v) = val {
                out.insert(key.clone(), v);
            }
        }
    }

    pub(crate) fn check_compatible<T: ScalarColumnType>(&self, key: &str) -> Result<(), GraphError> {
        if let Some(existing) = self.columns.get(key)
            && !T::matches_kind(existing)
        {
            return Err(GraphError::TypeMismatch {
                column: key.to_owned(),
                message: format!(
                    "expected column of type {}, found {}",
                    T::TYPE_NAME,
                    existing.type_name()
                ),
            });
        }
        Ok(())
    }

    pub(crate) fn set_typed<T: ScalarColumnType>(
        &mut self,
        key: &str,
        row: usize,
        value: T,
    ) -> Result<(), GraphError> {
        self.check_compatible::<T>(key)?;
        self.untyped_keys.remove(key);
        let len = self.len;
        let col = self
            .columns
            .entry(key.to_owned())
            .or_insert_with(|| T::new_empty_kind(len));
        T::set_in_kind(col, row, value);
        Ok(())
    }

    /// Synchronizes an untyped `Value` update (from JSON import or `set_node_data`)
    /// into the typed column store when all values for `key` share a scalar type.
    pub(crate) fn sync_untyped_value(&mut self, key: &str, row: usize, value: Option<&Value>) {
        if self.untyped_keys.contains_key(key) {
            return;
        }
        match value {
            None | Some(Value::Null) => {
                if let Some(col) = self.columns.get_mut(key) {
                    col.clear(row);
                }
            }
            Some(Value::Float(v)) => match self.columns.get_mut(key) {
                Some(ColumnKind::F64(c)) => c.set(row, *v),
                Some(ColumnKind::I64(c)) => {
                    let mut promoted = TypedColumn {
                        values: c.values.iter().map(|&x| x as f64).collect(),
                        present: c.present.clone(),
                    };
                    promoted.set(row, *v);
                    self.columns.insert(key.to_owned(), ColumnKind::F64(promoted));
                }
                Some(ColumnKind::U32(c)) => {
                    let mut promoted = TypedColumn {
                        values: c.values.iter().map(|&x| f64::from(x)).collect(),
                        present: c.present.clone(),
                    };
                    promoted.set(row, *v);
                    self.columns.insert(key.to_owned(), ColumnKind::F64(promoted));
                }
                Some(_) => {
                    self.columns.remove(key);
                    self.untyped_keys.insert(key.to_owned(), ());
                }
                None => {
                    let mut c = TypedColumn::<f64>::new_empty(self.len);
                    c.set(row, *v);
                    self.columns.insert(key.to_owned(), ColumnKind::F64(c));
                }
            },
            Some(Value::Int(v)) => match self.columns.get_mut(key) {
                Some(ColumnKind::F64(c)) => c.set(row, *v as f64),
                Some(ColumnKind::I64(c)) => c.set(row, *v),
                Some(ColumnKind::U32(c)) => {
                    if let Ok(u) = u32::try_from(*v) {
                        c.set(row, u);
                    } else {
                        let mut promoted = TypedColumn {
                            values: c.values.iter().map(|&x| i64::from(x)).collect(),
                            present: c.present.clone(),
                        };
                        promoted.set(row, *v);
                        self.columns.insert(key.to_owned(), ColumnKind::I64(promoted));
                    }
                }
                Some(_) => {
                    self.columns.remove(key);
                    self.untyped_keys.insert(key.to_owned(), ());
                }
                None => {
                    let mut c = TypedColumn::<f64>::new_empty(self.len);
                    c.set(row, *v as f64);
                    self.columns.insert(key.to_owned(), ColumnKind::F64(c));
                }
            },
            Some(Value::Bool(v)) => match self.columns.get_mut(key) {
                Some(ColumnKind::Bool(c)) => c.set(row, *v),
                Some(_) => {
                    self.columns.remove(key);
                    self.untyped_keys.insert(key.to_owned(), ());
                }
                None => {
                    let mut c = TypedColumn::<bool>::new_empty(self.len);
                    c.set(row, *v);
                    self.columns.insert(key.to_owned(), ColumnKind::Bool(c));
                }
            },
            Some(_) => {
                self.columns.remove(key);
                self.untyped_keys.insert(key.to_owned(), ());
            }
        }
    }
}

/// Sealed trait for scalar types supported by typed columns and [`crate::NodePatch`].
pub trait ScalarColumnType: Copy + Default + Into<Value> + private::Sealed {}

#[allow(private_interfaces)]
mod private {
    use super::{ColumnKind, TypedColumn};

    pub trait Sealed: Copy + Default {
        const TYPE_NAME: &'static str;
        fn matches_kind(kind: &ColumnKind) -> bool;
        fn new_empty_kind(len: usize) -> ColumnKind;
        fn set_in_kind(kind: &mut ColumnKind, row: usize, value: Self);
    }

    impl Sealed for f64 {
        const TYPE_NAME: &'static str = "f64";

        fn matches_kind(kind: &ColumnKind) -> bool {
            matches!(kind, ColumnKind::F64(_))
        }

        fn new_empty_kind(len: usize) -> ColumnKind {
            ColumnKind::F64(TypedColumn::new_empty(len))
        }

        fn set_in_kind(kind: &mut ColumnKind, row: usize, value: Self) {
            if let ColumnKind::F64(c) = kind {
                c.set(row, value);
            }
        }
    }

    impl Sealed for i64 {
        const TYPE_NAME: &'static str = "i64";

        fn matches_kind(kind: &ColumnKind) -> bool {
            matches!(kind, ColumnKind::I64(_))
        }

        fn new_empty_kind(len: usize) -> ColumnKind {
            ColumnKind::I64(TypedColumn::new_empty(len))
        }

        fn set_in_kind(kind: &mut ColumnKind, row: usize, value: Self) {
            if let ColumnKind::I64(c) = kind {
                c.set(row, value);
            }
        }
    }

    impl Sealed for u32 {
        const TYPE_NAME: &'static str = "u32";

        fn matches_kind(kind: &ColumnKind) -> bool {
            matches!(kind, ColumnKind::U32(_))
        }

        fn new_empty_kind(len: usize) -> ColumnKind {
            ColumnKind::U32(TypedColumn::new_empty(len))
        }

        fn set_in_kind(kind: &mut ColumnKind, row: usize, value: Self) {
            if let ColumnKind::U32(c) = kind {
                c.set(row, value);
            }
        }
    }

    impl Sealed for bool {
        const TYPE_NAME: &'static str = "bool";

        fn matches_kind(kind: &ColumnKind) -> bool {
            matches!(kind, ColumnKind::Bool(_))
        }

        fn new_empty_kind(len: usize) -> ColumnKind {
            ColumnKind::Bool(TypedColumn::new_empty(len))
        }

        fn set_in_kind(kind: &mut ColumnKind, row: usize, value: Self) {
            if let ColumnKind::Bool(c) = kind {
                c.set(row, value);
            }
        }
    }
}

impl ScalarColumnType for f64 {}
impl ScalarColumnType for i64 {}
impl ScalarColumnType for u32 {}
impl ScalarColumnType for bool {}
