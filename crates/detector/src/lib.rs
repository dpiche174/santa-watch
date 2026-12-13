//! Santa detection on single frames.
//!
//! Two detectors implement [`Detector`]:
//! * [`OnnxDetector`] runs a CNN classifier (santa / not santa) like the one from
//!   <https://github.com/salekd/santa>, exported to ONNX.
//! * [`ColorDetector`] is a model-free red + white heuristic, good enough for a toy setup.
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use image::{imageops::FilterType, RgbImage};
use tract_onnx::prelude::*;

pub trait Detector: Send {
    /// Probability-like score in `0.0..=1.0` that Santa is in the frame.
    fn score(&mut self, frame: &RgbImage) -> Result<f32>;
}

pub struct ColorDetector;

impl Detector for ColorDetector {
    fn score(&mut self, frame: &RgbImage) -> Result<f32> {
        let small = image::imageops::resize(frame, 64, 64, FilterType::Triangle);
        let (mut red, mut white) = (0u32, 0u32);
        for p in small.pixels() {
            let [r, g, b] = p.0;
            if r > 140 && g < 70 && b < 70 {
                red += 1;
            } else if r > 210 && g > 210 && b > 210 {
                white += 1;
            }
        }
        let total = (small.width() * small.height()) as f32;
        let red_score = (red as f32 / total / 0.10).min(1.0);
        let white_score = (white as f32 / total / 0.04).min(1.0);
        Ok((red_score * white_score).sqrt())
    }
}

type Model = RunnableModel<TypedFact, Box<dyn TypedOp>, Graph<TypedFact, Box<dyn TypedOp>>>;

/// Classifier model taking an NCHW float RGB image scaled to `0..1` and returning either
/// `[not_santa, santa]` probabilities or a single santa probability.
pub struct OnnxDetector {
    model: Model,
    size: u32,
}

impl OnnxDetector {
    pub fn load(path: impl AsRef<Path>, size: u32) -> Result<Self> {
        let path = path.as_ref();
        let model = tract_onnx::onnx()
            .model_for_path(path)
            .with_context(|| format!("loading {}", path.display()))?
            .with_input_fact(0, f32::fact([1, 3, size as usize, size as usize]).into())?
            .into_optimized()?
            .into_runnable()?;
        Ok(Self { model, size })
    }
}

impl Detector for OnnxDetector {
    fn score(&mut self, frame: &RgbImage) -> Result<f32> {
        let img = image::imageops::resize(frame, self.size, self.size, FilterType::Triangle);
        let s = self.size as usize;
        let input: Tensor = tract_ndarray::Array4::from_shape_fn((1, 3, s, s), |(_, c, y, x)| {
            img.get_pixel(x as u32, y as u32).0[c] as f32 / 255.0
        })
        .into();
        let out = self.model.run(tvec!(input.into()))?;
        let v = out[0].to_array_view::<f32>()?;
        match v.len() {
            1 => Ok(v.iter().copied().next().unwrap()),
            2 => Ok(v.iter().copied().nth(1).unwrap()),
            n => bail!("unexpected model output with {n} values"),
        }
    }
}

/// Turns noisy per-frame scores into discrete detections: requires several positive frames
/// in a row, then stays quiet for a cooldown period.
pub struct Debouncer {
    threshold: f32,
    required: u32,
    cooldown: Duration,
    streak: u32,
    peak: f32,
    last_fired: Option<Instant>,
}

impl Debouncer {
    pub fn new(threshold: f32, required: u32, cooldown: Duration) -> Self {
        Self {
            threshold,
            required,
            cooldown,
            streak: 0,
            peak: 0.0,
            last_fired: None,
        }
    }

    /// Returns the peak confidence when a new detection should be reported.
    pub fn update(&mut self, score: f32, now: Instant) -> Option<f32> {
        if score < self.threshold {
            self.streak = 0;
            self.peak = 0.0;
            return None;
        }
        self.streak += 1;
        self.peak = self.peak.max(score);
        let cooling = self
            .last_fired
            .is_some_and(|t| now.duration_since(t) < self.cooldown);
        if self.streak >= self.required && !cooling {
            self.last_fired = Some(now);
            self.streak = 0;
            return Some(std::mem::take(&mut self.peak));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn santa_like() -> RgbImage {
        RgbImage::from_fn(100, 100, |x, _| {
            if x < 40 {
                Rgb([200, 20, 20])
            } else if x < 55 {
                Rgb([250, 250, 250])
            } else {
                Rgb([30, 80, 30])
            }
        })
    }

    #[test]
    fn color_detector_separates_santa_from_background() {
        let mut d = ColorDetector;
        assert!(d.score(&santa_like()).unwrap() > 0.8);
        assert!(
            d.score(&RgbImage::from_pixel(100, 100, Rgb([30, 80, 30])))
                .unwrap()
                < 0.1
        );
        assert!(
            d.score(&RgbImage::from_pixel(100, 100, Rgb([200, 20, 20])))
                .unwrap()
                < 0.1
        );
    }

    #[test]
    fn debouncer_requires_streak_and_respects_cooldown() {
        let t0 = Instant::now();
        let mut d = Debouncer::new(0.5, 3, Duration::from_secs(10));
        assert_eq!(d.update(0.9, t0), None);
        assert_eq!(d.update(0.2, t0), None); // streak reset
        assert_eq!(d.update(0.8, t0), None);
        assert_eq!(d.update(0.9, t0), None);
        assert_eq!(d.update(0.7, t0), Some(0.9));
        for _ in 0..5 {
            assert_eq!(d.update(0.9, t0 + Duration::from_secs(1)), None);
        }
        assert!(d.update(0.9, t0 + Duration::from_secs(11)).is_some());
    }

    #[test]
    fn onnx_detector_runs_model() {
        use prost::Message;
        use tract_onnx::pb::{tensor_proto::DataType, *};
        // Hand-built model: softmax(flatten(x) · W) with 2 outputs, W favouring the red channel for "santa".
        let size = 4usize;
        let n = 3 * size * size;
        let mut w = vec![0f32; n * 2];
        for i in 0..size * size {
            w[i * 2 + 1] = 4.0; // red plane (channel 0) -> santa logit
            w[i * 2] = -4.0;
        }
        let tensor = |name: &str, dims: Vec<i64>, data: Vec<f32>| TensorProto {
            name: name.into(),
            dims,
            data_type: DataType::Float as i32,
            float_data: data,
            ..Default::default()
        };
        let vi = |name: &str, dims: &[i64]| ValueInfoProto {
            name: name.into(),
            r#type: Some(TypeProto {
                value: Some(type_proto::Value::TensorType(type_proto::Tensor {
                    elem_type: DataType::Float as i32,
                    shape: Some(TensorShapeProto {
                        dim: dims
                            .iter()
                            .map(|d| tensor_shape_proto::Dimension {
                                value: Some(tensor_shape_proto::dimension::Value::DimValue(*d)),
                                ..Default::default()
                            })
                            .collect(),
                    }),
                })),
                ..Default::default()
            }),
            ..Default::default()
        };
        let node = |op: &str, inputs: &[&str], out: &str, attrs: Vec<AttributeProto>| NodeProto {
            op_type: op.into(),
            input: inputs.iter().map(|s| s.to_string()).collect(),
            output: vec![out.into()],
            attribute: attrs,
            ..Default::default()
        };
        let graph = GraphProto {
            name: "t".into(),
            node: vec![
                node(
                    "Flatten",
                    &["x"],
                    "f",
                    vec![AttributeProto {
                        name: "axis".into(),
                        i: 1,
                        r#type: attribute_proto::AttributeType::Int as i32,
                        ..Default::default()
                    }],
                ),
                node("MatMul", &["f", "w"], "m", vec![]),
                node(
                    "Softmax",
                    &["m"],
                    "y",
                    vec![AttributeProto {
                        name: "axis".into(),
                        i: 1,
                        r#type: attribute_proto::AttributeType::Int as i32,
                        ..Default::default()
                    }],
                ),
            ],
            initializer: vec![tensor("w", vec![n as i64, 2], w)],
            input: vec![vi("x", &[1, 3, size as i64, size as i64])],
            output: vec![vi("y", &[1, 2])],
            ..Default::default()
        };
        let model = ModelProto {
            ir_version: 7,
            opset_import: vec![OperatorSetIdProto {
                domain: "".into(),
                version: 13,
            }],
            graph: Some(graph),
            ..Default::default()
        };
        let path = std::env::temp_dir().join(format!("santa-test-{}.onnx", std::process::id()));
        std::fs::write(&path, model.encode_to_vec()).unwrap();

        let mut d = OnnxDetector::load(&path, size as u32).unwrap();
        let red = d
            .score(&RgbImage::from_pixel(8, 8, Rgb([255, 0, 0])))
            .unwrap();
        let black = d
            .score(&RgbImage::from_pixel(8, 8, Rgb([0, 0, 0])))
            .unwrap();
        std::fs::remove_file(path).ok();
        assert!(red > 0.99, "red={red}");
        assert!((black - 0.5).abs() < 0.01, "black={black}");
    }
}
