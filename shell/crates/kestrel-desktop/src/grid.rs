//! The desktop's icon grid: cells numbered by column and row from the top-right corner,
//! filled column by column as macOS does.

use std::collections::HashSet;

/// One cell holds an icon and a two-line name.
pub const CELL_WIDTH: i32 = 104;
pub const CELL_HEIGHT: i32 = 118;
/// Space between the grid and the screen edges.
const MARGIN: i32 = 12;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Slot {
    pub col: i32,
    pub row: i32,
}

impl Slot {
    /// Reads a slot saved as "col,row".
    pub fn parse(text: &str) -> Option<Self> {
        let (col, row) = text.split_once(',')?;
        Some(Self {
            col: col.parse().ok()?,
            row: row.parse().ok()?,
        })
    }

    pub fn to_text(self) -> String {
        format!("{},{}", self.col, self.row)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Grid {
    width: i32,
    cols: i32,
    rows: i32,
}

impl Grid {
    /// The grid for a desktop of this size; None until the desktop has one.
    pub fn new(width: i32, height: i32) -> Option<Self> {
        if width <= 0 || height <= 0 {
            return None;
        }
        Some(Self {
            width,
            cols: ((width - 2 * MARGIN) / CELL_WIDTH).max(1),
            rows: ((height - 2 * MARGIN) / CELL_HEIGHT).max(1),
        })
    }

    pub fn contains(&self, slot: Slot) -> bool {
        (0..self.cols).contains(&slot.col) && (0..self.rows).contains(&slot.row)
    }

    /// Every slot in fill order: down each column, columns from the right.
    pub fn slots(self) -> impl Iterator<Item = Slot> {
        (0..self.cols).flat_map(move |col| (0..self.rows).map(move |row| Slot { col, row }))
    }

    /// Top-left corner of a slot's cell.
    pub fn origin(&self, slot: Slot) -> (f64, f64) {
        (
            f64::from(self.width - MARGIN - (slot.col + 1) * CELL_WIDTH),
            f64::from(MARGIN + slot.row * CELL_HEIGHT),
        )
    }

    /// The slot whose cell contains a point, or the nearest one at the grid's edge.
    pub fn slot_at(&self, x: f64, y: f64) -> Slot {
        let col = (f64::from(self.width - MARGIN) - x) / f64::from(CELL_WIDTH);
        let row = (y - f64::from(MARGIN)) / f64::from(CELL_HEIGHT);
        Slot {
            col: (col.floor() as i32).clamp(0, self.cols - 1),
            row: (row.floor() as i32).clamp(0, self.rows - 1),
        }
    }

    /// The free slot closest to `target`, or None when every slot is taken.
    pub fn nearest_free(self, target: Slot, taken: &HashSet<Slot>) -> Option<Slot> {
        self.slots()
            .filter(|slot| !taken.contains(slot))
            .min_by_key(|slot| (slot.col - target.col).pow(2) + (slot.row - target.row).pow(2))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_columns_from_the_right() {
        let grid = Grid::new(1000, 400).unwrap();
        let slots: Vec<_> = grid.slots().take(4).collect();
        assert_eq!(slots[0], Slot { col: 0, row: 0 });
        assert_eq!(slots[1], Slot { col: 0, row: 1 });
        assert_eq!(slots[3], Slot { col: 1, row: 0 });
        assert_eq!(
            grid.origin(slots[0]).0,
            f64::from(1000 - MARGIN - CELL_WIDTH)
        );
    }

    #[test]
    fn points_map_back_to_their_slot() {
        let grid = Grid::new(1000, 800).unwrap();
        for slot in grid.slots() {
            let (x, y) = grid.origin(slot);
            let center = (
                x + f64::from(CELL_WIDTH) / 2.0,
                y + f64::from(CELL_HEIGHT) / 2.0,
            );
            assert_eq!(grid.slot_at(center.0, center.1), slot);
        }
        assert_eq!(
            grid.slot_at(-50.0, 5000.0),
            Slot {
                col: grid.cols - 1,
                row: grid.rows - 1
            }
        );
    }

    #[test]
    fn nearest_free_skips_taken_slots() {
        let grid = Grid::new(1000, 800).unwrap();
        let target = Slot { col: 2, row: 2 };
        let taken = HashSet::from([target]);
        let free = grid.nearest_free(target, &taken).unwrap();
        assert_ne!(free, target);
        assert_eq!((free.col - 2).abs() + (free.row - 2).abs(), 1);
    }

    #[test]
    fn parses_saved_slots() {
        let slot = Slot { col: 3, row: 7 };
        assert_eq!(Slot::parse(&slot.to_text()), Some(slot));
        assert_eq!(Slot::parse("x,1"), None);
        assert_eq!(Slot::parse("4"), None);
    }
}
