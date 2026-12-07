use super::percentile;

#[derive(Clone, Copy)]
pub(super) struct ScanColor([f64; 3]);

impl ScanColor {
    pub fn from_voxel(rgb: [u32; 3], count: u32) -> Option<Self> {
        if count == 0 {
            return None;
        }
        let [r, g, b] = rgb.map(f64::from);
        let sum = r + g + b;
        // Channel ratios retain the color cast when the same surface is in
        // shade. Near-black returns have too little signal for reliable ratios.
        let mean = sum / (3.0 * f64::from(count));
        (mean >= 8.0).then(|| Self([(r - g) / sum, (b - g) / sum, (mean / 255.0).sqrt()]))
    }
}

/// The color of a geometrically plausible seed, with a robust spread. This
/// adapts to scan lighting, weathering and colored concrete in the input.
pub(super) struct ColorModel {
    center: [f64; 3],
    scale: [f64; 3],
}

impl ColorModel {
    pub fn learn(colors: impl Iterator<Item = ScanColor>) -> Option<Self> {
        let colors: Vec<_> = colors.collect();
        if colors.len() < 12 {
            return None;
        }
        let mut center = [0.0; 3];
        let mut scale = [0.0; 3];
        let mut values = Vec::with_capacity(colors.len());
        // Brightness varies more than chromaticity over adjacent faces.
        for (i, floor) in [0.025, 0.025, 0.14].into_iter().enumerate() {
            values.clear();
            values.extend(colors.iter().map(|c| c.0[i]));
            let median = percentile(&mut values, 0.5);
            for x in &mut values {
                *x = (*x - median).abs();
            }
            center[i] = median;
            scale[i] = (2.5 * percentile(&mut values, 0.5)).max(floor);
        }
        Some(Self { center, scale })
    }

    fn distance_squared(&self, color: ScanColor) -> f64 {
        color.0.iter().zip(self.center).zip(self.scale).map(|((&x, mean), scale)| ((x - mean) / scale).powi(2)).sum()
    }

    pub fn agreement(&self, color: ScanColor) -> f64 {
        1.0 / (1.0 + self.distance_squared(color) * 0.25)
    }

    pub fn weight(&self, color: ScanColor) -> f64 {
        // Keep every geometric observation in the fit. Strongly contrasting
        // returns have less influence than nearby returns consistent with it.
        0.55 + 0.45 * self.agreement(color)
    }
}
