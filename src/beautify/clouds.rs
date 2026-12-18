// Native port of the supplied shader's 3D simplex noise (Ashima Arts / Stefan Gustavson).
static GRADIENTS: std::sync::LazyLock<[[f32; 3]; 49]> = std::sync::LazyLock::new(|| {
    std::array::from_fn(|hash| {
        let grad = |v: usize| (2.0 * v as f32 + 0.5) / 7.0 - 1.0;
        let mut gx = grad(hash / 7);
        let mut gy = grad(hash % 7);
        let gz = 1.0 - gx.abs() - gy.abs();
        if gz <= 0.0 {
            gx -= gx.signum();
            gy -= gy.signum();
        }
        let norm = 1.792_842_9 - 0.853_734_73 * (gx * gx + gy * gy + gz * gz);
        [gx * norm, gy * norm, gz * norm]
    })
});

fn simplex(x: f32, y: f32, z: f32) -> f32 {
    let skew = (x + y + z) / 3.0;
    let [i, j, k] = [x, y, z].map(|v| (v + skew).floor());
    let unskew = (i + j + k) / 6.0;
    let [x, y, z] = [x - i, y - j, z - k].map(|v| v + unskew);
    let a = (x >= y) as u8 as f32;
    let b = (y >= z) as u8 as f32;
    let c = (z >= x) as u8 as f32;
    let permute = |v: i32| {
        let n = v.rem_euclid(289);
        ((n * 34 + 1) * n) % 289
    };
    let corner = |dx: f32, dy: f32, dz: f32, shift: f32| {
        let (x, y, z) = (x - dx + shift, y - dy + shift, z - dz + shift);
        let m = 0.6 - x * x - y * y - z * z;
        if m <= 0.0 {
            return 0.0;
        }
        let p = permute((k + dz) as i32);
        let p = permute(p + (j + dy) as i32);
        let hash = permute(p + (i + dx) as i32) as usize;
        let [gx, gy, gz] = GRADIENTS[hash % 49];
        m.powi(4) * (x * gx + y * gy + z * gz)
    };
    42.0 * (corner(0., 0., 0., 0.)
        + corner(a.min(1. - c), b.min(1. - a), c.min(1. - b), 1. / 6.)
        + corner(a.max(1. - c), b.max(1. - a), c.max(1. - b), 1. / 3.)
        + corner(1., 1., 1., 0.5))
}

fn fbm(mut x: f32, mut y: f32, mut t: f32) -> f32 {
    let mut value = 0.0;
    let mut amplitude = 0.52;
    for _ in 0..4 {
        value += amplitude * simplex(x, y, t);
        x *= 2.02;
        y *= 2.02;
        t *= 2.02;
        amplitude *= 0.48;
    }
    value
}

fn intensity(x: f32, y: f32, t: f32) -> f32 {
    let dx = fbm(x * 0.75 + 3.1, y * 0.75 + 1.7, t * 0.6);
    let dy = fbm(x * 0.75 - 2.4, y * 0.75 + 4.3, t * 0.6 + 10.0);
    let n = fbm(x + dx * 0.35, y + dy * 0.35, t);
    let v = ((n * 0.5 + 0.5 - 0.30) / 0.48).clamp(0., 1.);
    v * v * (3. - 2. * v)
}

fn bayer(x: usize, y: usize) -> f32 {
    let pair = |bit: usize| ((x >> bit & 1) * 2 + (y >> bit & 1) * 3) % 4;
    ((pair(0) * 16 + pair(1) * 4 + pair(2)) as f32 + 0.5) / 64.0
}

pub(super) fn raster(width: usize, height: usize, seconds: f32, light: bool) -> Vec<u8> {
    // Interpolate the smooth field, then threshold each dot separately to keep its edge sharp.
    let step = width.max(height).div_ceil(88);
    let scale = 1.65 / width.min(height) as f32;
    let row = |y: usize| {
        let v = (height as f32 * 0.5 - y as f32 - 0.5) * scale;
        (0..=width.div_ceil(step))
            .map(|i| {
                let u = ((i * step) as f32 + 0.5 - width as f32 * 0.5) * scale;
                intensity(u, v, seconds * 0.04)
            })
            .collect::<Vec<_>>()
    };
    let mut top = row(0);
    let mut bottom = row(step);
    let mut pixels = vec![0; width * height * 4];
    let color = if light { 0 } else { 255 };
    for y in 0..height {
        if y > 0 && y % step == 0 {
            top = bottom;
            bottom = row(y + step);
        }
        let fy = (y % step) as f32 / step as f32;
        let sample = |i: usize| top[i] + (bottom[i] - top[i]) * fy;
        for x in 0..width {
            let i = x / step;
            let fx = (x % step) as f32 / step as f32;
            let v = sample(i) + (sample(i + 1) - sample(i)) * fx;
            if v >= bayer(x, height - 1 - y) {
                let offset = (y * width + x) * 4;
                let alpha = ((if light { 24. } else { 38. }) + 12. * v) as u8;
                pixels[offset..offset + 4].copy_from_slice(&[color, color, color, alpha]);
            }
        }
    }
    pixels
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thresholds_cover_each_rank_once() {
        let mut ranks = std::array::from_fn::<_, 64, _>(|i| bayer(i % 8, i / 8));
        ranks.sort_by(f32::total_cmp);
        for (i, value) in ranks.into_iter().enumerate() {
            assert_eq!(value, (i as f32 + 0.5) / 64.);
        }
    }
    #[test]
    fn dots_evolve_and_follow_the_palette() {
        let frame = raster(183, 117, 0., false);
        assert_eq!(frame.len(), 183 * 117 * 4);
        assert!(frame.chunks_exact(4).any(|p| p[3] == 0));
        assert!(frame.chunks_exact(4).any(|p| p[0] == 255 && p[3] > 0));
        assert_ne!(frame, raster(183, 117, 5., false));
        let light = raster(183, 117, 0., true);
        for (d, l) in frame.chunks_exact(4).zip(light.chunks_exact(4)) {
            assert_eq!(l[0], 0);
            assert_eq!(d[3] > 0, l[3] > 0);
        }
    }
}
