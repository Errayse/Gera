use gera_math::{Mat4, Vec3, Vec4};

use crate::error::RenderError;

/// Maximum supported CSM cascades.
pub const MAX_CSM_CASCADES: usize = 4;

/// Configuration for Cascaded Shadow Maps (Practical Split Scheme).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CsmConfig {
    /// Number of cascades in `1..=4` (default: 3).
    pub cascade_count: usize,
    /// PSSM blend factor between uniform (0.0) and logarithmic (1.0) splits (default: 0.75).
    pub lambda: f32,
    /// Shadow map resolution in texels per cascade (default: 512).
    pub shadow_map_size: u32,
    /// Maximum shadow distance from the camera (default: 120.0).
    pub max_shadow_distance: f32,
}

impl Default for CsmConfig {
    fn default() -> Self {
        Self {
            cascade_count: 3,
            lambda: 0.75,
            shadow_map_size: 512,
            max_shadow_distance: 120.0,
        }
    }
}

/// Computed CSM cascade matrices and view-space split depths.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CsmResult {
    pub cascade_count: u32,
    pub light_view_proj: [Mat4; MAX_CSM_CASCADES],
    /// Positive view-space far depth for each cascade `[split0, split1, split2, split3]`.
    pub split_depths: [f32; MAX_CSM_CASCADES],
}

/// Compute Practical Split Scheme (PSSM) cascade far depths in view space.
pub fn compute_pssm_splits(
    near: f32,
    far: f32,
    cascade_count: usize,
    lambda: f32,
) -> Result<[f32; MAX_CSM_CASCADES], RenderError> {
    if !(1..=MAX_CSM_CASCADES).contains(&cascade_count) {
        return Err(RenderError::InvalidCsmConfig(format!(
            "cascade_count must be in 1..={MAX_CSM_CASCADES}, got {cascade_count}"
        )));
    }
    let z_near = near.max(0.01);
    let z_far = far.max(z_near + 0.1);
    let l = lambda.clamp(0.0, 1.0);

    let mut splits = [z_far; MAX_CSM_CASCADES];
    for (i, slot) in splits.iter_mut().enumerate().take(cascade_count) {
        let p = (i + 1) as f32 / cascade_count as f32;
        let log_split = z_near * (z_far / z_near).powf(p);
        let uni_split = z_near + (z_far - z_near) * p;
        *slot = l * log_split + (1.0 - l) * uni_split;
    }
    Ok(splits)
}

/// Compute texel-snapped Cascaded Shadow Map matrices for a directional light.
pub fn compute_csm(
    camera_view: Mat4,
    fov_y_radians: f32,
    aspect: f32,
    camera_near: f32,
    camera_far: f32,
    light_dir_world: Vec3,
    config: &CsmConfig,
) -> Result<CsmResult, RenderError> {
    let shadow_far = camera_far.min(config.max_shadow_distance).max(camera_near + 0.5);
    let split_depths = compute_pssm_splits(
        camera_near,
        shadow_far,
        config.cascade_count,
        config.lambda,
    )?;

    let light_dir = if light_dir_world.length_squared() > 1e-6 {
        light_dir_world.normalize()
    } else {
        Vec3::new(-0.4, -1.0, -0.3).normalize()
    };

    let inv_view = camera_view.inverse();
    let up = if light_dir.y.abs() > 0.98 {
        Vec3::Z
    } else {
        Vec3::Y
    };

    let mut light_view_proj = [Mat4::IDENTITY; MAX_CSM_CASCADES];
    let shadow_res = config.shadow_map_size.max(32) as f32;
    let tan_half_fov = (fov_y_radians * 0.5).tan();

    let mut prev_split = camera_near.max(0.01);
    for i in 0..config.cascade_count {
        let curr_split = split_depths[i];

        // Compute the 8 frustum corners in view space for [prev_split, curr_split], then transform to world.
        let near_h = prev_split * tan_half_fov;
        let near_w = near_h * aspect;
        let far_h = curr_split * tan_half_fov;
        let far_w = far_h * aspect;

        let view_corners = [
            Vec3::new(-near_w, -near_h, -prev_split),
            Vec3::new(near_w, -near_h, -prev_split),
            Vec3::new(near_w, near_h, -prev_split),
            Vec3::new(-near_w, near_h, -prev_split),
            Vec3::new(-far_w, -far_h, -curr_split),
            Vec3::new(far_w, -far_h, -curr_split),
            Vec3::new(far_w, far_h, -curr_split),
            Vec3::new(-far_w, far_h, -curr_split),
        ];

        let mut world_corners = [Vec3::ZERO; 8];
        let mut center = Vec3::ZERO;
        for (idx, vc) in view_corners.iter().enumerate() {
            let wc = (inv_view * Vec4::new(vc.x, vc.y, vc.z, 1.0)).truncate();
            world_corners[idx] = wc;
            center += wc;
        }
        center /= 8.0;

        // Bounding sphere radius of the cascade frustum slice (rotationally invariant for stable shadows).
        let mut radius = 0.0_f32;
        for wc in &world_corners {
            radius = radius.max((*wc - center).length());
        }
        // Round radius up slightly for stability across minor floating-point jitter.
        let radius = (radius * 16.0).ceil() / 16.0;
        let radius = radius.max(1.0);

        // Light view matrix looking along light_dir from a pulled-back eye so casters behind frustum are included.
        let z_pullback = (radius * 2.5).max(40.0);
        let base_light_view = look_at_rh_mat4(center - light_dir * z_pullback, center, up);

        // Texel snapping in light view space to prevent shadow-edge swimming during camera translation.
        let texel_size = (2.0 * radius) / shadow_res;
        let center_ls = (base_light_view * Vec4::new(center.x, center.y, center.z, 1.0)).truncate();
        let snapped_x = (center_ls.x / texel_size).floor() * texel_size;
        let snapped_y = (center_ls.y / texel_size).floor() * texel_size;
        let snap_offset = Vec3::new(snapped_x - center_ls.x, snapped_y - center_ls.y, 0.0);

        let light_proj = ortho_rh_z01(
            -radius + snap_offset.x,
            radius + snap_offset.x,
            -radius + snap_offset.y,
            radius + snap_offset.y,
            0.1,
            z_pullback + radius * 2.0,
        );

        light_view_proj[i] = light_proj * base_light_view;
        prev_split = curr_split;
    }

    Ok(CsmResult {
        cascade_count: config.cascade_count as u32,
        light_view_proj,
        split_depths,
    })
}

/// Right-handed look-at view matrix.
#[inline]
pub fn look_at_rh_mat4(eye: Vec3, center: Vec3, up: Vec3) -> Mat4 {
    let f = (center - eye).normalize_or_zero();
    let s = f.cross(up).normalize_or_zero();
    let u = s.cross(f);
    Mat4::from_cols(
        Vec4::new(s.x, u.x, -f.x, 0.0),
        Vec4::new(s.y, u.y, -f.y, 0.0),
        Vec4::new(s.z, u.z, -f.z, 0.0),
        Vec4::new(-s.dot(eye), -u.dot(eye), f.dot(eye), 1.0),
    )
}

/// Right-handed perspective projection with `[0, 1]` Vulkan/wgpu depth.
#[inline]
pub fn perspective_rh_z01(fov_y_radians: f32, aspect_ratio: f32, z_near: f32, z_far: f32) -> Mat4 {
    let f = 1.0 / (0.5 * fov_y_radians).tan();
    let r = z_far / (z_near - z_far);
    Mat4::from_cols(
        Vec4::new(f / aspect_ratio, 0.0, 0.0, 0.0),
        Vec4::new(0.0, f, 0.0, 0.0),
        Vec4::new(0.0, 0.0, r, -1.0),
        Vec4::new(0.0, 0.0, r * z_near, 0.0),
    )
}

/// Right-handed orthographic projection with `[0, 1]` Vulkan/wgpu depth.
#[inline]
pub fn ortho_rh_z01(left: f32, right: f32, bottom: f32, top: f32, near: f32, far: f32) -> Mat4 {
    let rml = right - left;
    let tmb = top - bottom;
    let fmn = far - near;
    Mat4::from_cols(
        Vec4::new(2.0 / rml, 0.0, 0.0, 0.0),
        Vec4::new(0.0, 2.0 / tmb, 0.0, 0.0),
        Vec4::new(0.0, 0.0, -1.0 / fmn, 0.0),
        Vec4::new(
            -(right + left) / rml,
            -(top + bottom) / tmb,
            -near / fmn,
            1.0,
        ),
    )
}
