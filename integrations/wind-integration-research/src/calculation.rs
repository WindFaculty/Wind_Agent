//! Deterministic calculations with reproducible lineage (WA07.P4.T2).
//!
//! A calculation stores its inputs, expression, output and a code hash of the
//! expression. Verification re-evaluates the expression and compares it to the
//! stored output, so a number cannot drift away from the operation that
//! produced it.

use serde::{Deserialize, Serialize};

use crate::error::ResearchError;
use crate::normalize::{unit_from_code, Quantity};
use crate::source::sha256_hex;

/// Arithmetic expression over quantities. Units are referenced by code so the
/// serialized form is stable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Expr {
    Literal {
        value: f64,
        unit: String,
    },
    Add {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Subtract {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Multiply {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Divide {
        left: Box<Expr>,
        right: Box<Expr>,
    },
    Convert {
        expr: Box<Expr>,
        unit: String,
    },
}

impl Expr {
    pub fn literal(value: f64, unit: impl Into<String>) -> Self {
        Expr::Literal {
            value,
            unit: unit.into(),
        }
    }

    pub fn sum(left: Expr, right: Expr) -> Self {
        Expr::Add {
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    pub fn multiply(left: Expr, right: Expr) -> Self {
        Expr::Multiply {
            left: Box::new(left),
            right: Box::new(right),
        }
    }

    pub fn convert(expr: Expr, unit: impl Into<String>) -> Self {
        Expr::Convert {
            expr: Box::new(expr),
            unit: unit.into(),
        }
    }

    pub fn evaluate(&self) -> Result<Quantity, ResearchError> {
        match self {
            Expr::Literal { value, unit } => Ok(Quantity::new(*value, unit_from_code(unit)?)),
            Expr::Add { left, right } => left.evaluate()?.add(&right.evaluate()?),
            Expr::Subtract { left, right } => left.evaluate()?.subtract(&right.evaluate()?),
            Expr::Multiply { left, right } => left.evaluate()?.multiply(&right.evaluate()?),
            Expr::Divide { left, right } => left.evaluate()?.divide(&right.evaluate()?),
            Expr::Convert { expr, unit } => expr.evaluate()?.convert_to(&unit_from_code(unit)?),
        }
    }

    /// Canonical, deterministic description used for the code hash.
    pub fn canonical(&self) -> String {
        match self {
            Expr::Literal { value, unit } => format!("lit({value},{unit})"),
            Expr::Add { left, right } => format!("add({},{})", left.canonical(), right.canonical()),
            Expr::Subtract { left, right } => {
                format!("sub({},{})", left.canonical(), right.canonical())
            }
            Expr::Multiply { left, right } => {
                format!("mul({},{})", left.canonical(), right.canonical())
            }
            Expr::Divide { left, right } => {
                format!("div({},{})", left.canonical(), right.canonical())
            }
            Expr::Convert { expr, unit } => format!("conv({},{unit})", expr.canonical()),
        }
    }
}

/// A reproducible calculation record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Calculation {
    pub calculation_id: String,
    pub expression: Expr,
    pub output: Quantity,
    pub code_hash: String,
}

impl Calculation {
    pub fn hash(expression: &Expr) -> String {
        sha256_hex(&expression.canonical())
    }

    /// Evaluate the expression and store its output and code hash.
    pub fn run(calculation_id: impl Into<String>, expression: Expr) -> Result<Self, ResearchError> {
        let output = expression.evaluate()?;
        let code_hash = Self::hash(&expression);
        Ok(Self {
            calculation_id: calculation_id.into(),
            expression,
            output,
            code_hash,
        })
    }

    /// Recompute the output from the stored expression.
    pub fn recompute(&self) -> Result<Quantity, ResearchError> {
        self.expression.evaluate()
    }

    /// Verify the stored output and code hash against a fresh evaluation.
    pub fn verify(&self) -> Result<(), ResearchError> {
        if self.code_hash != Self::hash(&self.expression) {
            return Err(ResearchError::ArithmeticMismatch {
                calculation: self.calculation_id.clone(),
            });
        }
        let recomputed = self.recompute()?;
        if !self.output.approx_eq(&recomputed, 1e-9).unwrap_or(false) {
            return Err(ResearchError::ArithmeticMismatch {
                calculation: self.calculation_id.clone(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::normalize::Unit;

    #[test]
    fn a_calculation_reproduces_its_output() {
        let expression = Expr::multiply(Expr::literal(4.0, "count"), Expr::literal(2.5, "USD"));
        let calculation = Calculation::run("calc_1", expression).unwrap();
        assert_eq!(calculation.output.value, 10.0);
        assert!(calculation.verify().is_ok());
    }

    #[test]
    fn a_tampered_output_is_caught() {
        let mut calculation =
            Calculation::run("calc_2", Expr::literal(1.0, "kg")).unwrap();
        calculation.output = Quantity::new(2.0, Unit::kilogram());
        assert!(matches!(
            calculation.verify(),
            Err(ResearchError::ArithmeticMismatch { .. })
        ));
    }

    #[test]
    fn mixing_dimensions_fails_during_evaluation() {
        let expression = Expr::sum(Expr::literal(1.0, "m"), Expr::literal(1.0, "kg"));
        assert!(matches!(
            expression.evaluate(),
            Err(ResearchError::UnitMismatch { .. })
        ));
    }
}
