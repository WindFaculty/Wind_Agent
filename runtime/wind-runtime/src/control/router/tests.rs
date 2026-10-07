    use super::*;

    fn window_row(hour_offset: i64, state: &str, provider: &str, model: &str) -> telemetry::RouterWindowRow {
        let now = Timestamp::now_utc().unix_millis();
        let at = Timestamp::from_unix_seconds((now / 1000) as i64 - hour_offset * 3600)
            .unwrap()
            .to_rfc3339_utc();
        telemetry::RouterWindowRow {
            provider: provider.to_string(),
            model_id: model.to_string(),
            state: state.to_string(),
            requested_at: at,
            first_token_at: None,
            finished_at: None,
            error_kind: None,
            error_code: None,
            input_tokens: None,
            output_tokens: None,
            cache_read_tokens: None,
            cache_write_tokens: None,
            total_tokens: None,
            cost_usd: None,
        }
    }

    #[test]
    fn empty_registry_reads_unknown_not_zero() {
        let view = assemble_dashboard(0, 0, Vec::new(), 24, 1_800_000_000_000, |id| id.into());
        assert_eq!(view.metrics.requests, None);
        assert_eq!(view.metrics.active_requests, None);
        assert_eq!(view.metrics.total_tokens, None);
        assert_eq!(view.metrics.cost_usd, None);
        assert!(view.series.is_empty());
        assert!(view.provider_traffic.is_empty());
    }

    #[test]
    fn buckets_count_requests_and_errors_by_hour() {
        let now_ms = Timestamp::now_utc().unix_millis();
        let rows = vec![
            window_row(0, "COMPLETED", "openrouter", "a"),
            window_row(1, "FAILED", "openrouter", "a"),
            window_row(2, "COMPLETED", "openai", "b"),
        ];
        let view = assemble_dashboard(3, 1, rows, 24, now_ms, |id| id.into());
        assert_eq!(view.metrics.requests, Some(3));
        assert_eq!(view.metrics.active_requests, Some(1));
        assert_eq!(view.metrics.rate_limited, Some(0));
        let requests = view
            .series
            .iter()
            .find(|series| series.id == "requests")
            .unwrap();
        let errors = view
            .series
            .iter()
            .find(|series| series.id == "errors")
            .unwrap();
        let sum = |series: &SeriesView| series.points.iter().map(|point| point.v).sum::<f64>();
        assert_eq!(sum(requests), 3.0);
        assert_eq!(sum(errors), 1.0);
        assert_eq!(requests.points.len(), 24);
        // A registry with rows but no usage reports no token/cost series.
        assert!(view.series.iter().all(|series| series.id != "tokens"));
        assert!(view.series.iter().all(|series| series.id != "cost"));
        assert_eq!(
            view.metrics.error_rate,
            Some(round1(1.0 / 3.0 * 100.0))
        );
    }

    #[test]
    fn usage_sums_skip_unknowns_without_inventing_zero() {
        let mut with_usage = window_row(1, "COMPLETED", "openrouter", "a");
        with_usage.input_tokens = Some(10);
        with_usage.output_tokens = Some(5);
        with_usage.cost_usd = Some(0.5);
        let no_usage = window_row(1, "COMPLETED", "openai", "b");
        let view = assemble_dashboard(
            2,
            0,
            vec![with_usage, no_usage],
            24,
            Timestamp::now_utc().unix_millis(),
            |id| id.into(),
        );
        assert_eq!(view.metrics.input_tokens, Some(10));
        assert_eq!(view.metrics.output_tokens, Some(5));
        assert_eq!(view.metrics.total_tokens, Some(15));
        assert_eq!(view.metrics.cost_usd, Some(0.5));
        assert_eq!(view.metrics.cache_tokens, None);
        let tokens = view
            .series
            .iter()
            .find(|series| series.id == "tokens")
            .unwrap();
        assert_eq!(tokens.points.iter().map(|point| point.v).sum::<f64>(), 15.0);
    }

    #[test]
    fn traffic_share_uses_window_rows_only() {
        let rows = vec![
            window_row(1, "COMPLETED", "openrouter", "a"),
            window_row(1, "COMPLETED", "openrouter", "a"),
            window_row(1, "COMPLETED", "openai", "b"),
        ];
        let view = assemble_dashboard(3, 0, rows, 24, Timestamp::now_utc().unix_millis(), |id| {
            format!("label-{id}")
        });
        assert_eq!(view.provider_traffic[0].provider_id, "openrouter");
        assert_eq!(view.provider_traffic[0].share, round1(200.0 / 3.0));
        assert_eq!(view.provider_traffic[0].label, "label-openrouter");
        assert_eq!(view.model_traffic.len(), 2);
    }

    #[test]
    fn health_state_mapping_and_worst_status() {
        assert_eq!(map_health_state("healthy"), "healthy");
        assert_eq!(map_health_state("rate_limited"), "degraded");
        assert_eq!(map_health_state("auth_failed"), "degraded");
        assert_eq!(map_health_state("circuit_open"), "offline");
        assert_eq!(map_health_state("unavailable"), "offline");
        assert_eq!(map_health_state("nonsense"), "unknown");
        assert_eq!(
            worst_health(["healthy", "degraded", "offline"].into_iter()),
            "offline"
        );
        assert_eq!(worst_health(["healthy"].into_iter()), "healthy");
        assert_eq!(worst_health(["healthy", "unknown"].into_iter()), "unknown");
        assert_eq!(worst_health([].into_iter()), "unknown");
    }

    #[test]
    fn percentile_nearest_rank_and_empty() {
        let values = vec![10.0, 20.0, 30.0, 40.0];
        assert_eq!(percentile(&mut values.clone(), 50.0), Some(20.0));
        assert_eq!(percentile(&mut values.clone(), 95.0), Some(40.0));
        assert_eq!(percentile(&mut Vec::new(), 50.0), None);
    }

    #[test]
    fn sidecar_attempt_maps_ref_to_alias_and_completion_to_ok() {
        let view = sidecar_attempt_view(telemetry::RouterSidecarAttemptRow {
            seq: 2,
            provider_id: "openrouter".into(),
            model: "anthropic/claude-sonnet-4.5".into(),
            credential_ref: "secret://openrouter".into(),
            started_at_utc: "2026-01-01T00:00:00Z".into(),
            finished_at_utc: Some("2026-01-01T00:00:02Z".into()),
            outcome: "Completed".into(),
            error_kind: None,
        });
        assert_eq!(view.credential_alias.as_deref(), Some("openrouter"));
        assert!(view.ok);
        assert_eq!(view.duration_ms, Some(2000.0));
    }
