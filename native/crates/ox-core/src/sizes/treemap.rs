// SPDX-License-Identifier: AGPL-3.0-only
//! The squarified treemap of a disk-usage tree: rectangles whose areas
//! match what each item takes, kept as close to square as the sizes allow.
//!
//! [`squarify`] lays out one level, after Bruls, Huizing and van Wijk,
//! "Squarified Treemaps" (2000): items biggest first fill rows along the
//! shorter side of the room left, and an item starts a new row when adding
//! it would make the row's worst aspect ratio worse. [`nested_layout`]
//! applies it level by level below a [`DiskUsageNode`], inside each
//! folder's own rectangle, so the window can draw and hit-test the tiles.

use super::DiskUsageNode;

/// A rectangle in the treemap's coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    /// The left edge.
    pub x: f64,
    /// The top edge.
    pub y: f64,
    /// The width.
    pub width: f64,
    /// The height.
    pub height: f64,
}

impl Rect {
    /// A rectangle at `x`, `y`, `width` by `height`.
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self { x, y, width, height }
    }

    /// Its area.
    pub fn area(&self) -> f64 {
        self.width * self.height
    }

    /// True when the point `x`, `y` is inside it, its left and top edges
    /// included.
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && y >= self.y && x < self.x + self.width && y < self.y + self.height
    }

    /// This rectangle shrunk by `by` on every side, or `None` when nothing
    /// is left.
    pub fn inset(&self, by: f64) -> Option<Self> {
        let inner = Self::new(
            self.x + by,
            self.y + by,
            self.width - 2.0 * by,
            self.height - 2.0 * by,
        );
        (inner.width > 0.0 && inner.height > 0.0).then_some(inner)
    }
}

/// One item's place in a level of the treemap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TreemapRect {
    /// The item's index in the sizes given to [`squarify`].
    pub index: usize,
    /// Where it is drawn.
    pub rect: Rect,
}

/// Lays out `sizes` in `bounds`, each rectangle's area in proportion to
/// its size. The result lists the items biggest first, and leaves out
/// items of size 0. The rectangles do not overlap and together fill
/// `bounds`.
#[expect(
    clippy::cast_precision_loss,
    reason = "a share of the screen needs no exact bytes"
)]
pub fn squarify(sizes: &[u64], bounds: Rect) -> Vec<TreemapRect> {
    let mut order: Vec<usize> = (0..sizes.len()).filter(|&index| sizes[index] > 0).collect();
    order.sort_by(|&a, &b| sizes[b].cmp(&sizes[a]).then(a.cmp(&b)));
    let total: f64 = order.iter().map(|&index| sizes[index] as f64).sum();
    if order.is_empty() || bounds.area() <= 0.0 || total <= 0.0 {
        return Vec::new();
    }
    let scale = bounds.area() / total;
    let areas: Vec<f64> = order.iter().map(|&index| sizes[index] as f64 * scale).collect();
    let mut placed = Vec::with_capacity(order.len());
    let mut room = bounds;
    let mut start = 0;
    while start < areas.len() {
        let side = room.width.min(room.height);
        let mut end = start + 1;
        while end < areas.len() && worst(&areas[start..=end], side) <= worst(&areas[start..end], side) {
            end += 1;
        }
        let is_last_row = end == areas.len();
        room = place_row(
            &order[start..end],
            &areas[start..end],
            room,
            is_last_row,
            &mut placed,
        );
        start = end;
    }
    placed
}

/// The worst aspect ratio in a row of `areas` laid along a side `side`
/// long.
fn worst(areas: &[f64], side: f64) -> f64 {
    let sum: f64 = areas.iter().sum();
    if sum <= 0.0 || side <= 0.0 {
        return f64::INFINITY;
    }
    let (smallest, largest) = areas.iter().fold((f64::INFINITY, 0.0_f64), |(low, high), &area| {
        (low.min(area), high.max(area))
    });
    let side_squared = side * side;
    let sum_squared = sum * sum;
    (side_squared * largest / sum_squared).max(sum_squared / (side_squared * smallest))
}

/// Places one row along the shorter side of `room` and returns the room
/// left beside it. The last row takes all of the room, so rounding never
/// leaves a gap.
fn place_row(
    indexes: &[usize],
    areas: &[f64],
    room: Rect,
    is_last_row: bool,
    placed: &mut Vec<TreemapRect>,
) -> Rect {
    let sum: f64 = areas.iter().sum();
    let count = areas.len();
    if room.width >= room.height {
        // A column at the left, as tall as the room.
        let width = if is_last_row {
            room.width
        } else {
            (sum / room.height).min(room.width)
        };
        let mut y = room.y;
        for (position, (&index, &area)) in indexes.iter().zip(areas).enumerate() {
            let height = if position + 1 == count {
                room.y + room.height - y
            } else {
                area / width
            };
            placed.push(TreemapRect {
                index,
                rect: Rect::new(room.x, y, width, height),
            });
            y += height;
        }
        Rect::new(room.x + width, room.y, room.width - width, room.height)
    } else {
        // A row at the top, as wide as the room.
        let height = if is_last_row {
            room.height
        } else {
            (sum / room.width).min(room.height)
        };
        let mut x = room.x;
        for (position, (&index, &area)) in indexes.iter().zip(areas).enumerate() {
            let width = if position + 1 == count {
                room.x + room.width - x
            } else {
                area / height
            };
            placed.push(TreemapRect {
                index,
                rect: Rect::new(x, room.y, width, height),
            });
            x += width;
        }
        Rect::new(room.x, room.y + height, room.width, room.height - height)
    }
}

/// How deep [`nested_layout`] goes, and the room it keeps.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NestedOptions {
    /// The most levels below the shown folder that get tiles.
    pub max_depth: usize,
    /// Tiles smaller than this on either side get no tiles inside them.
    pub min_side: f64,
    /// The room a folder's tile keeps around its contents.
    pub padding: f64,
    /// The strip a folder's tile keeps above its contents for its name,
    /// when the tile is at least three strips tall; 0 for none.
    pub header: f64,
}

impl Default for NestedOptions {
    fn default() -> Self {
        Self {
            max_depth: 4,
            min_side: 12.0,
            padding: 2.0,
            header: 0.0,
        }
    }
}

/// One tile of a nested treemap.
#[derive(Debug, Clone, PartialEq)]
pub struct TreemapTile {
    /// The child indexes from the shown folder to the tile's node; see
    /// [`DiskUsageNode::descendant`].
    pub path: Vec<usize>,
    /// Where it is drawn.
    pub rect: Rect,
}

impl TreemapTile {
    /// Its level below the shown folder, from 1.
    pub fn depth(&self) -> usize {
        self.path.len()
    }
}

/// The tiles of `folder`'s contents in `bounds`, level by level: a
/// folder's tile holds its own contents' tiles, inset by the padding. A
/// tile comes before the tiles inside it, so drawing them in order paints
/// a folder before its contents, and the last tile containing a point is
/// the innermost one there ([`tile_at`]).
pub fn nested_layout(folder: &DiskUsageNode, bounds: Rect, options: NestedOptions) -> Vec<TreemapTile> {
    let mut tiles = Vec::new();
    lay_out_level(folder, bounds, &mut Vec::new(), options, &mut tiles);
    tiles
}

fn lay_out_level(
    folder: &DiskUsageNode,
    bounds: Rect,
    path: &mut Vec<usize>,
    options: NestedOptions,
    tiles: &mut Vec<TreemapTile>,
) {
    let sizes: Vec<u64> = folder.children.iter().map(|child| child.bytes).collect();
    for placed in squarify(&sizes, bounds) {
        path.push(placed.index);
        tiles.push(TreemapTile {
            path: path.clone(),
            rect: placed.rect,
        });
        let child = &folder.children[placed.index];
        let is_big_enough = placed.rect.width >= options.min_side && placed.rect.height >= options.min_side;
        if child.is_folder() && path.len() < options.max_depth && is_big_enough {
            if let Some(inner) = placed.rect.inset(options.padding) {
                let inner = header_room(inner, options.header);
                lay_out_level(child, inner, path, options, tiles);
            }
        }
        path.pop();
    }
}

/// `inner` without a name strip `header` tall at its top, when it is tall
/// enough to keep one.
fn header_room(inner: Rect, header: f64) -> Rect {
    if header > 0.0 && inner.height >= 3.0 * header {
        Rect::new(inner.x, inner.y + header, inner.width, inner.height - header)
    } else {
        inner
    }
}

/// True when a folder's tile `rect` keeps a name strip `header` tall, as
/// [`nested_layout`] lays it out with the padding `padding`.
pub fn has_header(rect: &Rect, padding: f64, header: f64) -> bool {
    header > 0.0
        && rect
            .inset(padding)
            .is_some_and(|inner| inner.height >= 3.0 * header)
}

/// The innermost tile at the point `x`, `y`.
pub fn tile_at(tiles: &[TreemapTile], x: f64, y: f64) -> Option<&TreemapTile> {
    tiles.iter().rev().find(|tile| tile.rect.contains(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sizes::DiskUsageKind;

    const EPSILON: f64 = 1e-6;

    fn overlap(a: &Rect, b: &Rect) -> f64 {
        let width = (a.x + a.width).min(b.x + b.width) - a.x.max(b.x);
        let height = (a.y + a.height).min(b.y + b.height) - a.y.max(b.y);
        width.max(0.0) * height.max(0.0)
    }

    fn is_inside(inner: &Rect, outer: &Rect) -> bool {
        inner.x >= outer.x - EPSILON
            && inner.y >= outer.y - EPSILON
            && inner.x + inner.width <= outer.x + outer.width + EPSILON
            && inner.y + inner.height <= outer.y + outer.height + EPSILON
    }

    /// Sizes of a typical folder: a few big items and a long tail.
    const SIZES: [u64; 12] = [6, 6, 4, 3, 2, 2, 1, 900, 0, 37, 120, 15];

    #[test]
    fn rectangles_fill_the_bounds_without_overlapping() {
        for bounds in [
            Rect::new(0.0, 0.0, 600.0, 400.0),
            Rect::new(10.0, 20.0, 90.0, 700.0),
            Rect::new(0.0, 0.0, 1.0, 1.0),
        ] {
            let placed = squarify(&SIZES, bounds);

            let area: f64 = placed.iter().map(|placed| placed.rect.area()).sum();
            assert!(
                (area - bounds.area()).abs() < EPSILON * bounds.area().max(1.0),
                "{area}"
            );
            for (position, a) in placed.iter().enumerate() {
                assert!(is_inside(&a.rect, &bounds), "{a:?} in {bounds:?}");
                assert!(a.rect.width >= 0.0 && a.rect.height >= 0.0);
                for b in &placed[position + 1..] {
                    assert!(overlap(&a.rect, &b.rect) < EPSILON, "{a:?} and {b:?}");
                }
            }
        }
    }

    #[test]
    fn areas_follow_the_sizes_biggest_first() {
        let bounds = Rect::new(0.0, 0.0, 300.0, 200.0);
        let total: u64 = SIZES.iter().sum();

        let placed = squarify(&SIZES, bounds);

        assert_eq!(placed.len(), SIZES.len() - 1, "the empty item gets no rectangle");
        let sizes: Vec<u64> = placed.iter().map(|placed| SIZES[placed.index]).collect();
        let mut sorted = sizes.clone();
        sorted.sort_unstable_by(|a, b| b.cmp(a));
        assert_eq!(sizes, sorted);
        assert_eq!(placed[0].index, 7);
        for placed in &placed {
            #[expect(clippy::cast_precision_loss, reason = "small test sizes")]
            let expected = SIZES[placed.index] as f64 / total as f64 * bounds.area();
            assert!((placed.rect.area() - expected).abs() < 1e-6, "{placed:?}");
        }
    }

    #[test]
    fn equal_items_come_out_square() {
        let placed = squarify(&[1, 1, 1, 1], Rect::new(0.0, 0.0, 100.0, 100.0));

        for placed in placed {
            assert!((placed.rect.width - 50.0).abs() < EPSILON, "{placed:?}");
            assert!((placed.rect.height - 50.0).abs() < EPSILON, "{placed:?}");
        }
    }

    #[test]
    fn nothing_to_lay_out_gives_no_rectangles() {
        assert!(squarify(&[], Rect::new(0.0, 0.0, 10.0, 10.0)).is_empty());
        assert!(squarify(&[0, 0], Rect::new(0.0, 0.0, 10.0, 10.0)).is_empty());
        assert!(squarify(&[5], Rect::new(0.0, 0.0, 0.0, 10.0)).is_empty());
    }

    fn node(name: &str, bytes: u64, children: Vec<DiskUsageNode>) -> DiskUsageNode {
        DiskUsageNode {
            name: name.to_owned(),
            uri: format!("file:///srv/{name}"),
            kind: if children.is_empty() {
                DiskUsageKind::File
            } else {
                DiskUsageKind::Folder
            },
            bytes,
            items: 1,
            children,
            partial: false,
            pruned: false,
        }
    }

    #[test]
    fn nested_tiles_sit_inside_their_folder_and_hit_the_innermost() {
        let tree = node(
            "root",
            100,
            vec![
                node(
                    "Videos",
                    60,
                    vec![node("a.mkv", 40, vec![]), node("b.mkv", 20, vec![])],
                ),
                node("notes.txt", 40, vec![]),
            ],
        );
        let bounds = Rect::new(0.0, 0.0, 200.0, 100.0);

        let tiles = nested_layout(&tree, bounds, NestedOptions::default());

        let paths: Vec<_> = tiles.iter().map(|tile| tile.path.clone()).collect();
        assert_eq!(paths, [vec![0], vec![0, 0], vec![0, 1], vec![1]]);
        for tile in tiles.iter().filter(|tile| tile.depth() == 2) {
            assert!(
                is_inside(&tile.rect, &tiles[0].rect.inset(2.0).unwrap()),
                "{tile:?}"
            );
        }
        let inner = tiles[1].rect;
        let hit = tile_at(&tiles, inner.x + 1.0, inner.y + 1.0).unwrap();
        assert_eq!(hit.path, [0, 0]);
        let border = tile_at(&tiles, tiles[0].rect.x + 0.5, tiles[0].rect.y + 0.5).unwrap();
        assert_eq!(border.path, [0], "the folder's padding hits the folder");
        assert!(tile_at(&tiles, 500.0, 5.0).is_none());
        assert_eq!(
            tree.descendant(&hit.path).map(|node| node.name.as_str()),
            Some("a.mkv")
        );
    }

    #[test]
    fn small_tiles_and_deep_levels_get_no_contents() {
        let tree = node(
            "root",
            10,
            vec![node("a", 10, vec![node("b", 10, vec![node("c", 10, vec![])])])],
        );
        let shallow = NestedOptions {
            max_depth: 2,
            ..NestedOptions::default()
        };

        let tiles = nested_layout(&tree, Rect::new(0.0, 0.0, 100.0, 100.0), shallow);
        assert_eq!(tiles.len(), 2);

        let tiles = nested_layout(&tree, Rect::new(0.0, 0.0, 10.0, 10.0), NestedOptions::default());
        assert_eq!(tiles.len(), 1, "a tile under 12 pixels holds nothing");
    }

    #[test]
    fn a_tall_folder_keeps_a_strip_for_its_name() {
        let tree = node("root", 10, vec![node("a", 10, vec![node("b", 10, vec![])])]);
        let options = NestedOptions {
            header: 16.0,
            ..NestedOptions::default()
        };

        let tiles = nested_layout(&tree, Rect::new(0.0, 0.0, 100.0, 100.0), options);

        assert_eq!(tiles[1].rect, Rect::new(2.0, 18.0, 96.0, 80.0));
        assert!(has_header(&tiles[0].rect, 2.0, 16.0));
        assert!(!has_header(&Rect::new(0.0, 0.0, 100.0, 40.0), 2.0, 16.0));
    }
}
