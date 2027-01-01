//! Portal discovery and pairing, in plain Rust.
//!
//! The server scan collects portal blocks around players; this module turns a
//! heap of block positions into rectangles, clusters them into frames, and
//! pairs frames that belong together. Nothing here knows about the game —
//! `lib.rs` feeds it positions and acts on the frames it returns.

use std::collections::HashSet;

use crate::rules::{Frame, PortalLink, Turn, V3};

pub type BPos = [i32; 3];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PortalKind {
    /// A lit nether portal frame (vertical).
    Nether,
    /// The end return portal's flat sheet on the obsidian platform.
    EndReturn,
    /// A single end gateway block.
    EndGateway,
}

/// One rectangular opening found in the world.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiscoveredFrame {
    pub kind: PortalKind,
    pub frame: Frame,
    pub width: f64,
    pub height: f64,
    pub min: BPos,
    pub max: BPos,
}

/// Split positions into connected clusters (face neighbours only), biggest
/// first so callers can cap their work.
pub fn clusters(blocks: &[BPos]) -> Vec<Vec<BPos>> {
    let pending: HashSet<BPos> = blocks.iter().copied().collect();
    let mut rest: Vec<Vec<BPos>> = vec![];
    let mut seen: HashSet<BPos> = HashSet::new();
    for start in blocks {
        if seen.contains(start) {
            continue;
        }
        let mut cluster = Vec::new();
        let mut stack = vec![*start];
        seen.insert(*start);
        while let Some(p) = stack.pop() {
            cluster.push(p);
            for n in neighbours(p) {
                if pending.contains(&n) && seen.insert(n) {
                    stack.push(n);
                }
            }
        }
        rest.push(cluster);
    }
    rest.sort_by_key(|c| std::cmp::Reverse(c.len()));
    rest
}

fn neighbours(p: BPos) -> [BPos; 6] {
    [
        [p[0] + 1, p[1], p[2]],
        [p[0] - 1, p[1], p[2]],
        [p[0], p[1] + 1, p[2]],
        [p[0], p[1] - 1, p[2]],
        [p[0], p[1], p[2] + 1],
        [p[0], p[1], p[2] - 1],
    ]
}

/// Fit an axis-aligned rectangle to one cluster. The sheet must be one block
/// thick, fully filled, and inside the engine's 32-block side cap. Vertical
/// sheets face along their thin axis; the flat end-return sheet lies in the
/// horizontal plane.
pub fn rect_from_blocks(kind: PortalKind, blocks: &[BPos]) -> Option<DiscoveredFrame> {
    if blocks.is_empty() {
        return None;
    }
    let mut min = blocks[0];
    let mut max = blocks[0];
    for p in blocks {
        for i in 0..3 {
            min[i] = min[i].min(p[0 + i]);
            max[i] = max[i].max(p[0 + i]);
        }
    }
    let span = [max[0] - min[0] + 1, max[1] - min[1] + 1, max[2] - min[2] + 1];
    // One axis must be exactly one block thick; the other two are the sheet.
    let thin = [0, 1, 2].iter().find(|&&a| span[a] == 1).copied()?;
    let others: Vec<usize> = (0..3).filter(|&a| a != thin).collect();
    let (s0, s1) = (others[0], others[1]);
    if (blocks.len() as i32) != span[s0] * span[s1] {
        return None; // holes or a bent sheet: not a portal rectangle
    }
    // Distinct, or filling could pass on a duplicated list.
    let distinct: HashSet<BPos> = blocks.iter().copied().collect();
    if distinct.len() != blocks.len() {
        return None;
    }
    let width = span[s0] as f64;
    let height = span[s1] as f64;
    if width > 32.0 || height > 32.0 {
        return None;
    }
    let centre = |a: usize| (min[a] as f64 + max[a] as f64 + 1.0) / 2.0;
    let mut c = [0.0; 3];
    for a in 0..3 {
        c[a] = if a == thin { min[a] as f64 + 0.5 } else { centre(a) };
    }
    let (axis_w, axis_h, w, h) = if thin == 0 {
        // Vertical sheet in a constant-x plane: width runs along z.
        (V3::new(0.0, 0.0, 1.0), V3::new(0.0, 1.0, 0.0), span[2] as f64, span[1] as f64)
    } else if thin == 2 {
        // Vertical sheet in a constant-z plane: width runs along x.
        (V3::new(1.0, 0.0, 0.0), V3::new(0.0, 1.0, 0.0), span[0] as f64, span[1] as f64)
    } else {
        // Flat sheet (the end return): width along x, height back along -z so
        // the normal points up at whoever looks down into it.
        (V3::new(1.0, 0.0, 0.0), V3::new(0.0, 0.0, -1.0), span[0] as f64, span[2] as f64)
    };
    let frame = Frame::new(V3::new(c[0], c[1], c[2]), axis_w, axis_h)?;
    Some(DiscoveredFrame { kind, frame, width: w, height: h, min, max })
}

/// Frames of one kind from a scan's block list: cluster, fit, drop the rest.
pub fn discover(kind: PortalKind, blocks: &[BPos]) -> Vec<DiscoveredFrame> {
    clusters(blocks)
        .into_iter()
        .filter_map(|c| rect_from_blocks(kind, &c))
        .collect()
}

/// Greedily pair frames in one level: nearest centre wins, each frame used
/// once. Used for same-level pairs (two gateways, two mirror openings).
pub fn pair_up(frames: &[DiscoveredFrame]) -> Vec<(usize, usize)> {
    let mut free: Vec<bool> = vec![true; frames.len()];
    let mut pairs: Vec<(f64, usize, usize)> = Vec::new();
    for i in 0..frames.len() {
        for j in (i + 1)..frames.len() {
            let d = frames[i].frame.origin.sub(frames[j].frame.origin).len_sqr();
            pairs.push((d, i, j));
        }
    }
    pairs.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
    let mut out = Vec::new();
    for (_, i, j) in pairs {
        if free[i] && free[j] {
            free[i] = false;
            free[j] = false;
            out.push((i, j));
        }
    }
    out
}

/// Turn from a yaw change in degrees, snapped to the quarter turn the engine's
/// passages understand. Vanilla portal exits only ever turn by multiples of
/// 90 degrees, so this is exact for nether and end travel.
pub fn turn_from_yaw_delta(deg: f64) -> Turn {
    let quarter = ((deg / 90.0).round() as i32).rem_euclid(4);
    match quarter {
        0 => Turn::None,
        1 => Turn::Clockwise90,
        2 => Turn::Clockwise180,
        _ => Turn::Counterclockwise90,
    }
}

/// Build the engine passage for one direction of a discovered frame.
pub fn link_for(
    from: &DiscoveredFrame,
    dest_centre: V3,
    turn: Turn,
) -> PortalLink {
    PortalLink {
        near: from.frame,
        far_origin: dest_centre,
        turn,
        scale: 1.0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sheet_x() -> Vec<BPos> {
        // 2 wide (z) by 3 tall (y) at x = 5.
        let mut v = Vec::new();
        for y in 64..67 {
            for z in 10..12 {
                v.push([5, y, z]);
            }
        }
        v
    }

    #[test]
    fn vertical_sheet_fits_a_frame() {
        let f = rect_from_blocks(PortalKind::Nether, &sheet_x()).unwrap();
        assert_eq!(f.width, 2.0);
        assert_eq!(f.height, 3.0);
        assert_eq!(f.frame.origin, V3::new(5.5, 65.5, 11.0));
        assert_eq!(f.frame.axis_w, V3::new(0.0, 0.0, 1.0));
    }

    #[test]
    fn sheet_with_a_hole_is_rejected() {
        let mut v = sheet_x();
        v.pop();
        assert!(rect_from_blocks(PortalKind::Nether, &v).is_none());
    }

    #[test]
    fn flat_sheet_faces_up() {
        let mut v = Vec::new();
        for x in 0..3 {
            for z in 0..3 {
                v.push([x, 61, z]);
            }
        }
        let f = rect_from_blocks(PortalKind::EndReturn, &v).unwrap();
        assert_eq!(f.frame.origin, V3::new(1.5, 61.5, 1.5));
        assert_eq!(f.frame.normal(), V3::new(0.0, 1.0, 0.0));
    }

    #[test]
    fn clusters_split_disjoint_sheets() {
        let mut blocks = sheet_x();
        blocks.extend(sheet_x().into_iter().map(|p| [p[0] + 40, p[1], p[2]]));
        let found = discover(PortalKind::Nether, &blocks);
        assert_eq!(found.len(), 2);
    }

    #[test]
    fn pairing_takes_nearest_first() {
        let mk = |x: f64| DiscoveredFrame {
            kind: PortalKind::EndGateway,
            frame: Frame::new(V3::new(x, 64.5, 0.5), V3::new(1.0, 0.0, 0.0), V3::new(0.0, 1.0, 0.0)).unwrap(),
            width: 1.0,
            height: 1.0,
            min: [x as i32, 64, 0],
            max: [x as i32, 64, 0],
        };
        let frames = vec![mk(0.5), mk(10.5), mk(12.5), mk(100.5)];
        let pairs = pair_up(&frames);
        assert_eq!(pairs, vec![(1, 2), (0, 3)]);
    }

    #[test]
    fn yaw_delta_snaps_to_quarter_turns() {
        assert_eq!(turn_from_yaw_delta(0.0), Turn::None);
        assert_eq!(turn_from_yaw_delta(90.0), Turn::Clockwise90);
        assert_eq!(turn_from_yaw_delta(-90.0), Turn::Counterclockwise90);
        assert_eq!(turn_from_yaw_delta(180.0), Turn::Clockwise180);
        assert_eq!(turn_from_yaw_delta(270.0), Turn::Counterclockwise90);
        assert_eq!(turn_from_yaw_delta(450.0), Turn::Clockwise90);
    }
}
