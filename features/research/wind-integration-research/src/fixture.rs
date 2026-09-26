//! Deterministic research fixtures: a sound report, and a report carrying
//! fabricated citations, a unit mismatch, a time mismatch and contradictory
//! sources.

use crate::calculation::{Calculation, Expr};
use crate::claim::{Claim, ClaimKind, SourceRef};
use crate::normalize::{Quantity, Unit};
use crate::report::Report;
use crate::source::SourceRecord;

fn source_a() -> SourceRecord {
    SourceRecord::capture(
        "src_a",
        "https://example.test/alpha",
        "alpha",
        1_000,
        Some(1_000),
        "temperature: 10 C",
        None,
    )
    .expect("valid fixture source")
}

fn source_b() -> SourceRecord {
    SourceRecord::capture(
        "src_b",
        "https://example.test/beta",
        "beta",
        1_000,
        Some(1_000),
        "temperature: 80 F",
        None,
    )
    .expect("valid fixture source")
}

/// A report whose evidence is sound and reproduces exactly.
pub fn passing_report() -> Report {
    let calculation = Calculation::run(
        "calc_revenue",
        Expr::multiply(Expr::literal(1_200.0, "count"), Expr::literal(2.5, "USD")),
    )
    .expect("valid calculation");
    let claim = Claim::new(
        "c_revenue",
        ClaimKind::Fact,
        "revenue",
        "revenue is 3000 USD",
    )
    .with_value(Quantity::new(3_000.0, Unit::usd()))
    .with_calculation("calc_revenue")
    .with_source(SourceRef::new("src_a", "row 1", 1))
    .with_observed_at_ms(2_000);
    Report {
        report_id: "report_ok".to_string(),
        scope: "market_research".to_string(),
        produced_at_ms: 1_000,
        sources: vec![source_a()],
        claims: vec![claim],
        calculations: vec![calculation],
        requested_actions: vec![],
    }
}

/// A report that the verifier must reject: fabricated citation, time mismatch,
/// unit mismatch, an arithmetic drift and two contradictory sources.
pub fn failing_report() -> Report {
    let calc_good = Calculation::run("calc_mass", Expr::literal(1.0, "kg")).expect("valid");
    let expression = Expr::literal(1.0, "kg");
    let calc_bad = Calculation {
        calculation_id: "calc_bad".to_string(),
        code_hash: Calculation::hash(&expression),
        expression,
        output: Quantity::new(2.0, Unit::kilogram()),
    };

    let fact_ok = Claim::new("c_fact_ok", ClaimKind::Fact, "ok", "a supported fact")
        .with_source(SourceRef::new("src_a", "row 1", 1))
        .with_observed_at_ms(2_000);
    let fabricated = Claim::new(
        "c_fabricated",
        ClaimKind::Fact,
        "fab",
        "cites a missing source",
    )
    .with_source(SourceRef::new("src_missing", "row 2", 1))
    .with_observed_at_ms(2_000);
    let time_mismatch = Claim::new("c_time", ClaimKind::Fact, "when", "observed too early")
        .with_source(SourceRef::new("src_a", "row 3", 1))
        .with_observed_at_ms(500);
    let price_celsius = Claim::new("c_price_c", ClaimKind::Fact, "price", "10 C")
        .with_value(Quantity::new(10.0, Unit::celsius()))
        .with_source(SourceRef::new("src_a", "row 4", 1))
        .with_observed_at_ms(2_000);
    let price_fahrenheit = Claim::new("c_price_f", ClaimKind::Fact, "price", "80 F")
        .with_value(Quantity::new(80.0, Unit::fahrenheit()))
        .with_source(SourceRef::new("src_b", "row 5", 1))
        .with_observed_at_ms(2_000);
    let unit_mismatch = Claim::new(
        "c_unit",
        ClaimKind::Fact,
        "units",
        "meters from a mass calc",
    )
    .with_value(Quantity::new(1.0, Unit::meter()))
    .with_calculation("calc_mass")
    .with_source(SourceRef::new("src_a", "row 6", 1))
    .with_observed_at_ms(2_000);

    Report {
        report_id: "report_bad".to_string(),
        scope: "market_research".to_string(),
        produced_at_ms: 1_000,
        sources: vec![source_a(), source_b()],
        claims: vec![
            fact_ok,
            fabricated,
            time_mismatch,
            price_celsius,
            price_fahrenheit,
            unit_mismatch,
        ],
        calculations: vec![calc_good, calc_bad],
        requested_actions: vec![],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{ReportVerifier, Verdict};
    use crate::source::SourceLedger;

    /// A corpus holding what the fixture claims to have captured.
    fn captured(report: &Report) -> SourceLedger {
        report.sources.clone().into_iter().collect()
    }

    #[test]
    fn the_sound_fixture_passes() {
        let report = passing_report();
        let verification = ReportVerifier::default().verify(&report, &captured(&report));
        assert_eq!(verification.verdict, Verdict::Passed);
    }

    #[test]
    fn the_failing_fixture_is_caught_by_code() {
        let report = failing_report();
        let verification = ReportVerifier::default().verify(&report, &captured(&report));
        assert_eq!(verification.verdict, Verdict::Failed);
        for code in [
            "fabricated_citation",
            "time_mismatch",
            "unit_mismatch",
            "arithmetic_mismatch",
            "unresolved_contradiction",
        ] {
            assert!(verification.has_code(code), "missing issue code {code}");
        }
    }
}
