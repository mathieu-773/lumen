//! In-memory 100-entry undo/redo ring buffer for non-destructive culling mutations.

use std::collections::VecDeque;

use crate::model::CullingMutation;

pub const DEFAULT_UNDO_CAPACITY: usize = 100;

#[derive(Debug, Clone)]
pub struct UndoStack {
    capacity: usize,
    undo: VecDeque<CullingMutation>,
    redo: Vec<CullingMutation>,
}

impl Default for UndoStack {
    fn default() -> Self {
        Self::new(DEFAULT_UNDO_CAPACITY)
    }
}

impl UndoStack {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            undo: VecDeque::with_capacity(capacity.max(1)),
            redo: Vec::new(),
        }
    }

    pub fn push(&mut self, mutation: CullingMutation) {
        if mutation.old_value == mutation.new_value {
            return;
        }
        if self.undo.len() == self.capacity {
            self.undo.pop_front();
        }
        self.undo.push_back(mutation);
        self.redo.clear();
    }

    pub fn pop_undo(&mut self) -> Option<CullingMutation> {
        let m = self.undo.pop_back()?;
        self.redo.push(m.clone());
        Some(m)
    }

    pub fn pop_redo(&mut self) -> Option<CullingMutation> {
        let m = self.redo.pop()?;
        if self.undo.len() == self.capacity {
            self.undo.pop_front();
        }
        self.undo.push_back(m.clone());
        Some(m)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo.len()
    }

    pub fn clear(&mut self) {
        self.undo.clear();
        self.redo.clear();
    }
}
