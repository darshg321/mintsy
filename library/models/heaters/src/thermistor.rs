//! A resistor that falls with the temperature, by the table of its data sheet or by its beta.
use board::PartSpec;
use serde_json::Value;

const KELVIN: f64 = 273.15;

pub enum Curve {
    /// Resistance at 25 °C, and beta.
    Beta(f64, f64),
    /// Reciprocal of the absolute temperature, and logarithm of the resistance, hottest first. Between two points the curve is as
    /// straight as with a beta.
    Table(Vec<(f64, f64)>),
}

impl Curve {
    /// `sensor_table` is a list of [°C, ohms]. Without one `sensor_ohms` and `sensor_beta` count.
    pub fn new(spec: &PartSpec) -> Self {
        let point = |point: &Value| {
            let [celsius, ohms] = [point.get(0)?.as_f64()?, point.get(1)?.as_f64()?];
            (ohms > 0.0 && celsius > -KELVIN).then(|| (1.0 / (celsius + KELVIN), ohms.ln()))
        };
        let table = spec.params.get("sensor_table").and_then(Value::as_array);
        let mut points: Vec<_> = table.into_iter().flatten().filter_map(point).collect();
        points.sort_by(|a, b| a.0.total_cmp(&b.0));
        // whoever gives a beta means that one, and not the table of the entry
        if points.len() < 2 || spec.params.contains_key("sensor_beta") {
            return Self::Beta(spec.param_f64("sensor_ohms", 100e3).max(1.0), spec.param_f64("sensor_beta", 3950.0));
        }
        Self::Table(points)
    }
    pub fn ohms(&self, celsius: f64) -> f64 {
        let inverse = 1.0 / (celsius + KELVIN).max(1.0);
        match self {
            Self::Beta(ohms, beta) => ohms * (beta * (inverse - 1.0 / (25.0 + KELVIN))).exp(),
            Self::Table(points) => {
                let after = points.partition_point(|point| point.0 < inverse).clamp(1, points.len() - 1);
                let (low, high) = (points[after - 1], points[after]);
                (low.1 + (inverse - low.0) * (high.1 - low.1) / (high.0 - low.0)).exp()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn curve(params: Value) -> Curve {
        let params = if let Value::Object(params) = params { params } else { Default::default() };
        Curve::new(&PartSpec { params, ..PartSpec::default() })
    }

    #[test]
    fn beta_ties_two_temperatures_together() {
        let curve = curve(json!({ "sensor_ohms": 10_000, "sensor_beta": 3380 }));
        assert!((curve.ohms(25.0) - 10_000.0).abs() < 1e-6);
        // Murata NCP18XH103, B25/85 3435, gives 1451 ohms at 85 °C; with the B25/50 of 3380 it is 1496
        assert!((curve.ohms(85.0) - 1496.0).abs() < 10.0, "{}", curve.ohms(85.0));
    }

    #[test]
    fn a_table_goes_through_its_points_and_on_behind_them() {
        let curve = curve(json!({ "sensor_table": [[0, 326_560.0], [25, 100_000.0], [100, 5_569.3], [200, 471.6]] }));
        for (celsius, ohms) in [(0.0, 326_560.0), (25.0, 100_000.0), (100.0, 5_569.3), (200.0, 471.6)] {
            assert!((curve.ohms(celsius) / ohms - 1.0).abs() < 1e-9);
        }
        assert!(curve.ohms(150.0) < 5_569.3 && curve.ohms(150.0) > 471.6);
        assert!(curve.ohms(250.0) < 471.6 && curve.ohms(-20.0) > 326_560.0);
    }
}
