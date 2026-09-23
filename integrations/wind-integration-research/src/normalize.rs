//! Unit/currency/time normalization and transformation lineage (WA07.P4.T2).
//!
//! A value is only comparable after it is normalized to a base unit, and the
//! transformation is recorded so a reviewer can replay it. Currency
//! conversion is never inferred: it needs an explicit rate plus an as-of
//! source.

use serde::{Deserialize, Serialize};

use crate::error::ResearchError;

/// Physical/economic dimension of a unit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Dimension {
    Mass,
    Length,
    Temperature,
    Currency,
    Ratio,
    Count,
    Time,
}

/// A unit defined by its linear transform to the dimension's base unit:
/// `base = value * to_base + offset`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unit {
    pub code: String,
    pub dimension: Dimension,
    pub to_base: f64,
    pub offset: f64,
}

impl Unit {
    pub fn new(code: impl Into<String>, dimension: Dimension, to_base: f64, offset: f64) -> Self {
        Self {
            code: code.into(),
            dimension,
            to_base,
            offset,
        }
    }

    pub fn celsius() -> Self {
        Self::new("C", Dimension::Temperature, 1.0, 0.0)
    }

    pub fn fahrenheit() -> Self {
        Self::new("F", Dimension::Temperature, 5.0 / 9.0, -160.0 / 9.0)
    }

    pub fn kelvin() -> Self {
        Self::new("K", Dimension::Temperature, 1.0, -273.15)
    }

    pub fn kilogram() -> Self {
        Self::new("kg", Dimension::Mass, 1.0, 0.0)
    }

    pub fn pound() -> Self {
        Self::new("lb", Dimension::Mass, 0.45359237, 0.0)
    }

    pub fn meter() -> Self {
        Self::new("m", Dimension::Length, 1.0, 0.0)
    }

    pub fn kilometer() -> Self {
        Self::new("km", Dimension::Length, 1_000.0, 0.0)
    }

    pub fn mile() -> Self {
        Self::new("mi", Dimension::Length, 1_609.344, 0.0)
    }

    pub fn ratio() -> Self {
        Self::new("ratio", Dimension::Ratio, 1.0, 0.0)
    }

    pub fn count() -> Self {
        Self::new("count", Dimension::Count, 1.0, 0.0)
    }

    pub fn usd() -> Self {
        Self::new("USD", Dimension::Currency, 1.0, 0.0)
    }

    pub fn vnd() -> Self {
        Self::new("VND", Dimension::Currency, 1.0, 0.0)
    }

    pub fn to_base(&self, value: f64) -> f64 {
        value * self.to_base + self.offset
    }

    pub fn from_base(&self, base: f64) -> f64 {
        (base - self.offset) / self.to_base
    }

    pub fn code(&self) -> &str {
        &self.code
    }
}

/// Resolve a well-known unit code.
pub fn unit_from_code(code: &str) -> Result<Unit, ResearchError> {
    let unit = match code {
        "C" => Unit::celsius(),
        "F" => Unit::fahrenheit(),
        "K" => Unit::kelvin(),
        "kg" => Unit::kilogram(),
        "lb" => Unit::pound(),
        "m" => Unit::meter(),
        "km" => Unit::kilometer(),
        "mi" => Unit::mile(),
        "ratio" => Unit::ratio(),
        "count" => Unit::count(),
        "USD" => Unit::usd(),
        "VND" => Unit::vnd(),
        other => return Err(ResearchError::UnknownUnit(other.to_string())),
    };
    Ok(unit)
}

/// A value with a unit.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Quantity {
    pub value: f64,
    pub unit: Unit,
}

/// One recorded transformation for lineage.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Transformation {
    pub from_unit: String,
    pub to_unit: String,
    pub reason: String,
}

/// Transformation lineage of a normalized value.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Lineage {
    pub steps: Vec<Transformation>,
}

impl Lineage {
    pub fn record(&mut self, from: &Unit, to: &Unit, reason: impl Into<String>) {
        self.steps.push(Transformation {
            from_unit: from.code.clone(),
            to_unit: to.code.clone(),
            reason: reason.into(),
        });
    }

    pub fn is_empty(&self) -> bool {
        self.steps.is_empty()
    }
}

impl Quantity {
    pub fn new(value: f64, unit: Unit) -> Self {
        Self { value, unit }
    }

    pub fn convert_to(&self, target: &Unit) -> Result<Quantity, ResearchError> {
        if self.unit.dimension != target.dimension {
            return Err(ResearchError::UnitMismatch {
                left: self.unit.code.clone(),
                right: target.code.clone(),
            });
        }
        if self.unit.dimension == Dimension::Currency && self.unit.code != target.code {
            return Err(ResearchError::CurrencyRateRequired {
                from: self.unit.code.clone(),
                to: target.code.clone(),
            });
        }
        let base = self.unit.to_base(self.value);
        Ok(Quantity::new(target.from_base(base), target.clone()))
    }

    pub fn add(&self, other: &Quantity) -> Result<Quantity, ResearchError> {
        let converted = other.convert_to(&self.unit)?;
        Ok(Quantity::new(
            self.value + converted.value,
            self.unit.clone(),
        ))
    }

    pub fn subtract(&self, other: &Quantity) -> Result<Quantity, ResearchError> {
        let converted = other.convert_to(&self.unit)?;
        Ok(Quantity::new(
            self.value - converted.value,
            self.unit.clone(),
        ))
    }

    pub fn multiply(&self, other: &Quantity) -> Result<Quantity, ResearchError> {
        match (self.unit.dimension, other.unit.dimension) {
            (Dimension::Ratio | Dimension::Count, _) => {
                Ok(Quantity::new(self.value * other.value, other.unit.clone()))
            }
            (_, Dimension::Ratio | Dimension::Count) => {
                Ok(Quantity::new(self.value * other.value, self.unit.clone()))
            }
            _ => Err(ResearchError::UnitMismatch {
                left: self.unit.code.clone(),
                right: other.unit.code.clone(),
            }),
        }
    }

    pub fn divide(&self, other: &Quantity) -> Result<Quantity, ResearchError> {
        if other.value == 0.0 {
            return Err(ResearchError::Invalid("division by zero".to_string()));
        }
        match (self.unit.dimension, other.unit.dimension) {
            (_, Dimension::Ratio | Dimension::Count) => {
                Ok(Quantity::new(self.value / other.value, self.unit.clone()))
            }
            (left, right) if left == right => {
                Ok(Quantity::new(self.value / other.value, Unit::ratio()))
            }
            _ => Err(ResearchError::UnitMismatch {
                left: self.unit.code.clone(),
                right: other.unit.code.clone(),
            }),
        }
    }

    /// Compare two quantities after normalization.
    pub fn approx_eq(&self, other: &Quantity, epsilon: f64) -> Result<bool, ResearchError> {
        let converted = other.convert_to(&self.unit)?;
        Ok((self.value - converted.value).abs() <= epsilon)
    }
}

/// A normalized value carrying its lineage.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedValue {
    pub value: f64,
    pub unit: Unit,
    pub lineage: Lineage,
}

impl NormalizedValue {
    pub fn normalize(
        quantity: &Quantity,
        target: &Unit,
        reason: impl Into<String>,
    ) -> Result<Self, ResearchError> {
        let converted = quantity.convert_to(target)?;
        let mut lineage = Lineage::default();
        lineage.record(&quantity.unit, target, reason);
        Ok(Self {
            value: converted.value,
            unit: target.clone(),
            lineage,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temperature_converts_through_the_base_unit() {
        let freezing = Quantity::new(0.0, Unit::celsius());
        let f = freezing.convert_to(&Unit::fahrenheit()).unwrap();
        assert!((f.value - 32.0).abs() < 1e-9, "{}", f.value);
    }

    #[test]
    fn mixing_dimensions_is_a_unit_mismatch() {
        assert!(matches!(
            Quantity::new(1.0, Unit::meter()).add(&Quantity::new(1.0, Unit::kilogram())),
            Err(ResearchError::UnitMismatch { .. })
        ));
    }

    #[test]
    fn currency_needs_an_explicit_rate() {
        assert!(matches!(
            Quantity::new(1.0, Unit::usd()).convert_to(&Unit::vnd()),
            Err(ResearchError::CurrencyRateRequired { .. })
        ));
    }

    #[test]
    fn lineage_records_the_transformation() {
        let normalized = NormalizedValue::normalize(
            &Quantity::new(100.0, Unit::fahrenheit()),
            &Unit::celsius(),
            "report base",
        )
        .unwrap();
        assert_eq!(normalized.lineage.steps.len(), 1);
        assert_eq!(normalized.lineage.steps[0].from_unit, "F");
        assert_eq!(normalized.lineage.steps[0].to_unit, "C");
    }
}
