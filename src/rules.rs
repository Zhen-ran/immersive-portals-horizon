//! Portal frame maths in plain Rust, no game types.
//!
//! A portal is a rectangle: a centre, a width axis and a height axis at right
//! angles. A link says where the centre comes out, how the far side is turned
//! about the vertical axis, and the scale between the two sides (1.0 within one
//! dimension). These rules mirror the engine's own Passage shape so a link
//! computed here can be handed straight to `register_passage`.

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct V3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

impl V3 {
    pub const fn new(x: f64, y: f64, z: f64) -> Self {
        Self { x, y, z }
    }

    pub fn add(self, o: V3) -> V3 {
        V3::new(self.x + o.x, self.y + o.y, self.z + o.z)
    }

    pub fn sub(self, o: V3) -> V3 {
        V3::new(self.x - o.x, self.y - o.y, self.z - o.z)
    }

    pub fn mul(self, s: f64) -> V3 {
        V3::new(self.x * s, self.y * s, self.z * s)
    }

    pub fn neg(self) -> V3 {
        self.mul(-1.0)
    }

    pub fn dot(self, o: V3) -> f64 {
        self.x * o.x + self.y * o.y + self.z * o.z
    }

    pub fn cross(self, o: V3) -> V3 {
        V3::new(
            self.y * o.z - self.z * o.y,
            self.z * o.x - self.x * o.z,
            self.x * o.y - self.y * o.x,
        )
    }

    pub fn len_sqr(self) -> f64 {
        self.dot(self)
    }

    pub fn is_finite(self) -> bool {
        self.x.is_finite() && self.y.is_finite() && self.z.is_finite()
    }
}

/// How the far side is turned about the vertical axis, as vanilla's Rotation:
/// a clockwise quarter turn takes south (+z) to west (-x).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Turn {
    #[default]
    None,
    Clockwise90,
    Clockwise180,
    Counterclockwise90,
}

impl Turn {
    pub fn turned(self, v: V3) -> V3 {
        match self {
            Turn::None => v,
            Turn::Clockwise90 => V3::new(-v.z, v.y, v.x),
            Turn::Clockwise180 => V3::new(-v.x, v.y, -v.z),
            Turn::Counterclockwise90 => V3::new(v.z, v.y, -v.x),
        }
    }
}

/// One side of a portal: where it is and which way its width and height run.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    pub origin: V3,
    pub axis_w: V3,
    pub axis_h: V3,
}

const EPS: f64 = 1e-6;

impl Frame {
    /// None unless both axes are finite unit vectors at a right angle: the same
    /// checks the engine applies when a passage is registered.
    pub fn new(origin: V3, axis_w: V3, axis_h: V3) -> Option<Self> {
        if !origin.is_finite() || !axis_w.is_finite() || !axis_h.is_finite() {
            return None;
        }
        if (axis_w.len_sqr() - 1.0).abs() > EPS || (axis_h.len_sqr() - 1.0).abs() > EPS {
            return None;
        }
        if axis_w.dot(axis_h).abs() > EPS {
            return None;
        }
        Some(Self { origin, axis_w, axis_h })
    }

    /// The way out of the rectangle's front face.
    pub fn normal(&self) -> V3 {
        self.axis_w.cross(self.axis_h)
    }

    /// Coordinates in the frame: along the width, along the height, and out of
    /// the front face.
    pub fn to_local(&self, p: V3) -> V3 {
        let d = p.sub(self.origin);
        V3::new(d.dot(self.axis_w), d.dot(self.axis_h), d.dot(self.normal()))
    }
}

/// A one-way link from a near frame to a far side.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PortalLink {
    pub near: Frame,
    pub far_origin: V3,
    pub turn: Turn,
    /// Far side size over near side size: 1.0 in one dimension, 1/8 going from
    /// the overworld into the nether.
    pub scale: f64,
}

impl PortalLink {
    pub fn new(near: Frame, far_origin: V3, turn: Turn, scale: f64) -> Option<Self> {
        if !far_origin.is_finite() || !scale.is_finite() || scale <= 0.0 {
            return None;
        }
        Some(Self { near, far_origin, turn, scale })
    }

    /// The far side's frame: the near axes turned about the vertical.
    pub fn far_frame(&self) -> Frame {
        Frame {
            origin: self.far_origin,
            axis_w: self.turn.turned(self.near.axis_w),
            axis_h: self.turn.turned(self.near.axis_h),
        }
    }

    /// Where a point on the near side comes out on the far side. A path through
    /// the opening maps to a straight path out of the far side — that is what
    /// makes crossing feel seamless.
    pub fn transform_point(&self, p: V3) -> V3 {
        let far = self.far_frame();
        let l = self.near.to_local(p);
        far.origin
            .add(far.axis_w.mul(l.x * self.scale))
            .add(far.axis_h.mul(l.y * self.scale))
            .add(far.normal().mul(l.z * self.scale))
    }

    /// Where a far-side point came from: the inverse of `transform_point`.
    /// A sound heard on the far side replays through the opening at the
    /// near-side point this returns.
    pub fn transform_point_inverse(&self, p: V3) -> V3 {
        let far = self.far_frame();
        let d = p.sub(far.origin);
        let l = V3::new(
            d.dot(far.axis_w) / self.scale,
            d.dot(far.axis_h) / self.scale,
            d.dot(far.normal()) / self.scale,
        );
        self.near
            .origin
            .add(self.near.axis_w.mul(l.x))
            .add(self.near.axis_h.mul(l.y))
            .add(self.near.normal().mul(l.z))
    }

    /// A direction (velocity, look) carried through: turned, and scaled with
    /// the link.
    pub fn transform_velocity(&self, v: V3) -> V3 {
        let far = self.far_frame();
        let l = V3::new(
            v.dot(self.near.axis_w),
            v.dot(self.near.axis_h),
            v.dot(self.near.normal()),
        );
        far.axis_w
            .mul(l.x * self.scale)
            .add(far.axis_h.mul(l.y * self.scale))
            .add(far.normal().mul(l.z * self.scale))
    }

    /// True when the step from `prev` to `cur` passes through this opening:
    /// it crosses the plane inside the rectangle.
    pub fn crossed(&self, prev: V3, cur: V3, width: f64, height: f64) -> bool {
        let a = self.near.to_local(prev);
        let b = self.near.to_local(cur);
        if a.z == 0.0 || a.z.signum() == b.z.signum() {
            return false;
        }
        let t = a.z / (a.z - b.z);
        let u = a.x + (b.x - a.x) * t;
        let v = a.y + (b.y - a.y) * t;
        u.abs() <= width / 2.0 && v.abs() <= height / 2.0
    }
}

/// Vanilla nether linking scales the horizontal axes by eight: eight blocks
/// overworld-side are one block nether-side. Height is not scaled.
pub const NETHER_RATIO: f64 = 8.0;

pub fn to_nether_pos(overworld: V3) -> V3 {
    V3::new(overworld.x / NETHER_RATIO, overworld.y, overworld.z / NETHER_RATIO)
}

pub fn to_overworld_pos(nether: V3) -> V3 {
    V3::new(nether.x * NETHER_RATIO, nether.y, nether.z * NETHER_RATIO)
}

/// The fastest anyone falls after coming through an end portal, in blocks per
/// tick. Tuned by feel in the Java fork: fast enough not to float, slow
/// enough that the landing never hurts.
pub const END_PORTAL_MAX_FALL_SPEED: f64 = 0.94;

/// Cap the downward speed, leave everything else alone.
pub fn capped_fall_velocity(v: V3) -> V3 {
    if v.y < -END_PORTAL_MAX_FALL_SPEED {
        V3::new(v.x, -END_PORTAL_MAX_FALL_SPEED, v.z)
    } else {
        v
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near_frame() -> Frame {
        // A 2x3 opening centred at (0.5, 65.5, 8.5), facing south like the
        // example in the engine's passages guide.
        Frame::new(
            V3::new(0.5, 65.5, 8.5),
            V3::new(1.0, 0.0, 0.0),
            V3::new(0.0, 1.0, 0.0),
        )
        .unwrap()
    }

    fn assert_v3(got: V3, want: V3) {
        assert!(
            got.sub(want).len_sqr() < 1e-18,
            "got {got:?}, want {want:?}"
        );
    }

    #[test]
    fn frame_rejects_bad_axes() {
        let good_w = V3::new(1.0, 0.0, 0.0);
        let good_h = V3::new(0.0, 1.0, 0.0);
        assert!(Frame::new(V3::new(0.0, 0.0, 0.0), good_w, good_h).is_some());
        // Not unit length.
        assert!(Frame::new(V3::new(0.0, 0.0, 0.0), V3::new(2.0, 0.0, 0.0), good_h).is_none());
        // Not at a right angle.
        assert!(Frame::new(V3::new(0.0, 0.0, 0.0), good_w, good_w).is_none());
        // Not finite.
        assert!(Frame::new(V3::new(f64::NAN, 0.0, 0.0), good_w, good_h).is_none());
    }

    #[test]
    fn quarter_turn_matches_the_guide_example() {
        // Clockwise90 takes the width axis (+x) to +z, so a point one block
        // east of the centre comes out one block south of the far centre.
        let link = PortalLink::new(
            near_frame(),
            V3::new(100.5, 65.5, 8.5),
            Turn::Clockwise90,
            1.0,
        )
        .unwrap();
        assert_v3(link.transform_velocity(V3::new(0.0, 0.0, 1.0)), V3::new(-1.0, 0.0, 0.0));
        assert_v3(
            link.transform_point(V3::new(1.5, 65.5, 8.5)),
            V3::new(100.5, 65.5, 9.5),
        );
    }

    #[test]
    fn half_turn_pair_crosses_continuously() {
        // Two openings facing each other in one dimension: the far side is
        // turned 180, so walking +x through the near opening exits walking -x.
        let link = PortalLink::new(
            near_frame(),
            V3::new(10.5, 65.5, 8.5),
            Turn::Clockwise180,
            1.0,
        )
        .unwrap();
        let a = V3::new(0.5, 65.5, 8.0); // just behind the plane (normal is +z)
        let b = V3::new(0.5, 65.5, 9.0); // just past it
        assert_v3(link.transform_point(a), V3::new(10.5, 65.5, 9.0));
        assert_v3(link.transform_point(b), V3::new(10.5, 65.5, 8.0));
        assert_v3(link.transform_velocity(V3::new(0.0, 0.0, 1.0)), V3::new(0.0, 0.0, -1.0));
        assert!(link.crossed(a, b, 2.0, 3.0));
    }

    #[test]
    fn crossing_needs_the_plane_inside_the_rectangle() {
        let link = PortalLink::new(
            near_frame(),
            V3::new(10.5, 65.5, 8.5),
            Turn::Clockwise180,
            1.0,
        )
        .unwrap();
        let a = V3::new(0.5, 65.5, 8.0);
        // Beside the opening (x past the 2-wide rectangle).
        assert!(!link.crossed(a.add(V3::new(3.0, 0.0, 0.0)), b_same(a).add(V3::new(3.0, 0.0, 0.0)), 2.0, 3.0));
        // Moving away instead of through.
        assert!(!link.crossed(a, a.sub(V3::new(0.0, 0.0, 1.0)), 2.0, 3.0));

        fn b_same(p: V3) -> V3 {
            V3::new(p.x, p.y, p.z + 1.0)
        }
    }

    #[test]
    fn inverse_transform_round_trips() {
        let link = PortalLink::new(
            near_frame(),
            V3::new(100.5, 65.5, 8.5),
            Turn::Clockwise90,
            1.0,
        )
        .unwrap();
        for p in [
            V3::new(0.5, 65.5, 8.5),
            V3::new(1.5, 66.5, 9.5),
            V3::new(0.5, 64.5, 7.0),
        ] {
            assert_v3(link.transform_point_inverse(link.transform_point(p)), p);
        }
        let scaled = PortalLink::new(
            near_frame(),
            V3::new(10.5, 65.5, 8.5),
            Turn::Clockwise180,
            0.125,
        )
        .unwrap();
        let p = V3::new(8.5, 67.5, 12.5);
        assert_v3(scaled.transform_point_inverse(scaled.transform_point(p)), p);
    }

    #[test]
    fn fall_speed_is_capped_and_nothing_else_changes() {
        assert_eq!(
            capped_fall_velocity(V3::new(0.1, -2.5, 0.3)),
            V3::new(0.1, -END_PORTAL_MAX_FALL_SPEED, 0.3)
        );
        // Upward and gentle falls pass through untouched.
        assert_eq!(capped_fall_velocity(V3::new(0.0, 0.4, 0.0)).y, 0.4);
        assert_eq!(capped_fall_velocity(V3::new(0.0, -0.5, 0.0)).y, -0.5);
        assert_eq!(
            capped_fall_velocity(V3::new(0.0, -END_PORTAL_MAX_FALL_SPEED, 0.0)).y,
            -END_PORTAL_MAX_FALL_SPEED
        );
    }

    #[test]
    fn nether_scaling_moves_the_horizontal_axes_only() {
        let ow = V3::new(80.0, 64.0, -16.0);
        assert_v3(to_nether_pos(ow), V3::new(10.0, 64.0, -2.0));
        assert_v3(to_overworld_pos(to_nether_pos(ow)), ow);
    }
}
