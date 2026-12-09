//! Arena-based area tree mirroring C `Area`.
//!
//! Positions are relative to the panel window, sizes include borders, and
//! children are stored in paint order (later siblings are drawn on top).

use std::ops::{Index, IndexMut};

use crate::kind::AreaKind;

/// Handle of an [`Area`] inside an [`AreaTree`].
pub type AreaId = usize;

/// C `Layout`: how an area gets its main-axis size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SizeMode {
    /// Size distributed by the parent with `relayout_with_constraint`.
    #[default]
    Dynamic,
    /// Size set by the widget's resize callback (or `desired` as fallback).
    Fixed,
}

/// C `Alignment`: placement of visible children on the main axis.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Alignment {
    #[default]
    Left,
    Center,
    Right,
}

/// One node of the area tree.
///
/// The geometry (`x`, `y`, `width`, `height`) is relative to the panel window;
/// paddings keep C's confusing names: `padding_xlr` is the main-axis padding on
/// both ends, `padding_y` is the cross-axis padding, and `padding_x` is the
/// spacing between siblings.
#[derive(Clone, Debug)]
pub struct Area {
    pub name: String,
    pub kind: AreaKind,
    pub parent: Option<AreaId>,
    pub children: Vec<AreaId>,
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    /// Preferred main-axis size for a `Fixed` area without a widget resize.
    pub desired: i32,
    /// C `on_screen`; hidden areas are skipped by layout and hit testing.
    pub on_screen: bool,
    pub size_mode: SizeMode,
    pub alignment: Alignment,
    pub padding_xlr: i32,
    pub padding_y: i32,
    pub padding_x: i32,
    /// Index into [`crate::layout::LayoutCtx::backgrounds`] (0 when unset).
    pub background: usize,
    /// Set when the size must be recalculated.
    pub resize_needed: bool,
    /// Set when the position or size changed during layout.
    pub changed: bool,
    /// Set when the area must be repainted.
    pub redraw_needed: bool,
    /// The widget overrides the default layout of its children.
    pub on_change_layout: bool,
}

impl Area {
    /// Creates an area with C's defaults except `resize_needed = true`, so the
    /// first layout pass always visits it.
    ///
    /// `Area::new` defaults to `AreaKind::Panel`, `SizeMode::Dynamic`,
    /// `Alignment::Left`, `on_screen = false` and zero geometry/padding.
    pub fn new(name: impl Into<String>) -> Self {
        Area {
            name: name.into(),
            kind: AreaKind::Panel,
            parent: None,
            children: Vec::new(),
            x: 0,
            y: 0,
            width: 0,
            height: 0,
            desired: 0,
            on_screen: false,
            size_mode: SizeMode::Dynamic,
            alignment: Alignment::Left,
            padding_xlr: 0,
            padding_y: 0,
            padding_x: 0,
            background: 0,
            resize_needed: true,
            changed: false,
            redraw_needed: false,
            on_change_layout: false,
        }
    }
}

/// Arena owning every [`Area`] of one panel.
///
/// `Area::parent` and `Area::children` are public for now. The tree must stay
/// **acyclic**: layout and hit testing recurse without a visited set, so a
/// cycle created by hand-editing `children` causes infinite recursion. Use
/// [`AreaTree::add_child`] (which only links detached areas) and never point a
/// child at an ancestor. Removal and slot reuse are deliberately absent: before
/// Task 25 the runtime must add tombstones or generational ids so a stale
/// [`AreaId`] cannot alias a reused slot.
#[derive(Clone, Debug, Default)]
pub struct AreaTree {
    areas: Vec<Area>,
}

impl AreaTree {
    /// Number of areas in the arena.
    pub fn len(&self) -> usize {
        self.areas.len()
    }

    /// Whether the arena has no areas.
    pub fn is_empty(&self) -> bool {
        self.areas.is_empty()
    }

    /// Appends a parentless area and returns its id.
    pub fn add(&mut self, area: Area) -> AreaId {
        debug_assert!(
            area.parent.is_none(),
            "AreaTree::add: area '{}' already has parent {:?}; use add_child",
            area.name,
            area.parent
        );
        let id = self.areas.len();
        debug_assert!(
            area.children.iter().all(|&child| child < id),
            "AreaTree::add: area '{}' references a child id that does not exist yet",
            area.name
        );
        self.areas.push(area);
        id
    }

    /// Appends `area` as a child of `parent` and returns the new id.
    ///
    /// Panics on an invalid parent id before touching the arena. Like C
    /// `add_area`, adding a child marks the parent for relayout.
    pub fn add_child(&mut self, parent: AreaId, mut area: Area) -> AreaId {
        assert!(
            parent < self.areas.len(),
            "AreaTree::add_child: invalid parent id {parent} (len {})",
            self.areas.len()
        );
        debug_assert!(
            area.parent.is_none(),
            "AreaTree::add_child: area '{}' is already attached to parent {:?}",
            area.name,
            area.parent
        );
        let id = self.areas.len();
        debug_assert!(
            area.children.iter().all(|&child| child < id),
            "AreaTree::add_child: area '{}' references a child id that does not exist yet",
            area.name
        );
        area.parent = Some(parent);
        self.areas.push(area);
        self.areas[parent].children.push(id);
        self.areas[parent].resize_needed = true;
        id
    }

    /// Returns the area for `id`, or `None` when the id is out of range.
    pub fn get(&self, id: AreaId) -> Option<&Area> {
        self.areas.get(id)
    }

    /// Returns a mutable area for `id`, or `None` when the id is out of range.
    pub fn get_mut(&mut self, id: AreaId) -> Option<&mut Area> {
        self.areas.get_mut(id)
    }

    /// Iterates over the direct children of `id`, in paint order.
    pub fn children(&self, id: AreaId) -> impl Iterator<Item = AreaId> + '_ {
        debug_assert!(
            id < self.areas.len(),
            "AreaTree::children: invalid area id {id} (len {})",
            self.areas.len()
        );
        self.areas[id].children.iter().copied()
    }
}

impl Index<AreaId> for AreaTree {
    type Output = Area;

    fn index(&self, id: AreaId) -> &Area {
        debug_assert!(
            id < self.areas.len(),
            "AreaTree index: invalid area id {id} (len {})",
            self.areas.len()
        );
        &self.areas[id]
    }
}

impl IndexMut<AreaId> for AreaTree {
    fn index_mut(&mut self, id: AreaId) -> &mut Area {
        debug_assert!(
            id < self.areas.len(),
            "AreaTree index_mut: invalid area id {id} (len {})",
            self.areas.len()
        );
        &mut self.areas[id]
    }
}
