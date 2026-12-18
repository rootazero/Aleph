#!/usr/bin/env bash
# Reuse the CI Core test log. A missing or renamed test must fail the gate.
set -euo pipefail

# Probe changes must still apply to the integrated production sources.
git apply --check qa/session_plan/probe.patch
git apply --check qa/session_plan/allocation.patch
log=$(mktemp)
trap 'rm -f "$log"' EXIT

check_suite() {
    cargo test --locked --lib "$@" | tee "$log"
    grep -Eq '^test result: ok. [1-9][0-9]* passed' "$log"
}

SESSION_PLAN_SERVER= SESSION_PLAN_RELEASE_TEST= python3 -S -B -m unittest discover -s qa/session_plan -p 'test_*.py' -v 2>&1 | tee "$log"
for name in test_search_log_is_bound_to_the_running_build test_embedded_test_lines test_recount_rejects_empty_selection test_recount_rejects_partial_selection test_reclassified_unchanged_lines test_categories test_frozen_paths \
    test_rejects_forged_suite_success test_search_failure_preserves_stage test_partial_frame_fails test_silent_subscription_cannot_pass test_balanced_orders test_grid_rejects_symmetric_loss test_constant_difference test_group_reversal \
    test_spill_rejects_same_wrong_history test_profile_isolation test_provenance test_candidate_identity test_direct_candidate_rejects_control_as_candidate \
    test_stale_row_is_not_visible test_frozen_margin test_zero_baseline_uses_absolute_delta \
    test_reject_duplicate_sessions test_control_tamper test_peak_per_child \
    test_peak_is_one_pair_per_process_group test_screen_input_identity test_stage_overlap test_span_identity test_empty_history_probe test_parallel_publish_is_not_attributed test_offload_can_be_direct_or_via_spill \
    test_control_units test_failed_batch test_no_gain_on_primary_regression \
    test_recomputed_search_needs_the_current_rank test_only_exact_source_rank_and_body_are_accepted test_background_messages_do_not_consume_search_steps \
    test_hit_must_follow_receipt_before_completion test_receipt_timeout_cannot_dispatch_or_retry \
    test_workload_drift_is_separate_from_search_failure test_matched_prefix_checks_identity_and_bytes \
    test_prefix_setup_avoids_whole_seconds_before_sending test_spill_gap_cannot_pass_with_a_stale_or_unpaired_terminal \
    test_only_number_and_stamp_change test_unlogged_window_is_independent_of_vocab_audit \
    test_wrong_pair_identity test_cannot_drop_a_conditional_stage \
    test_activity_needs_independent_logs test_panel_needs_matching_observations test_short_visibility_and_unresolved_veto \
    test_legacy_only_fails test_search_veto test_unresolved_poll_interval test_resource_unit_change \
    test_missing_allocation_group test_missing_allocation_counter test_allocation_rejects_foreign_tree \
    test_receipt_route_and_evidence test_visible_commit_evidence \
    test_resource_missing_or_reordered test_exact_search_and_prefix_coverage test_zero_bound_is_not_a_precise_null \
    test_replication_preserves_original_batches test_evidence_and_short_guard test_visible_interval_includes_capture \
    test_wrong_draft_or_stale_row test_panel_needs_one_complete_current_row test_panel_relaunch_records_delay \
    test_control test_fixed_snapshots test_paired_runs test_percentiles_and_failures; do
    grep -Eq "^$name .* \.\.\. ok$" "$log" || { echo "Missing passing measurement test $name" >&2; exit 1; }
done

core_tests=(
    failed_clear_preserves_session_binding unbound_write_denied_even_with_shared_handle
    numbers_survive_append_and_restart invalid_number_metadata_never_rewrites_the_file
    plan_metadata_can_follow_items_but_must_be_unique_within_plan
    spill_unicode_quota_and_atomic_replace spill_failed_index_transaction_rolls_back_both_tables
    spill_suffix_collision_keeps_distinct_file_identity spill_source_scope_before_rank
    spill_recovery_tools_limit_hints_and_storage spill_recovery_hints_follow_available_storage
    failed_registry_replace_preserves_the_durable_pair same_file_concurrent_edits
    failed_unbind_keeps_both_owners_until_retry delete_reports_failed_unbind_and_keeps_the_session_for_retry
    legacy_numbers_persist_on_the_first_real_edit_only legacy_checked_ellipsis_keeps_its_number_when_adding_a_note
    plan_history_matches_commit plan_deleted_session_never_reuses_revisions_even_after_clear
    scratchpad_sqlite_delete_abort_keeps_binding_and_history scratchpad_cancelled_deletion_restores_binding_file_on_abort
    plan_discovery history_serves_the_durable_execution_list a_denied_history_does_not_leak_the_execution_list
    plan_events_require_explicit_session_ownership plan_revoked_while_queued_and_plan_v1_matches_classic desktop_ipc_drops_plan_revoked_behind_blocked_writer
)
if [[ $# -eq 0 ]]; then
    check_suite -p alephcore -- "${core_tests[@]}"
fi
for name in "${core_tests[@]}"; do
    grep -Fq "::$name ... ok" "${1:-$log}" || { echo "Missing passing Core test $name" >&2; exit 1; }
done
check_suite -p aleph-protocol plan::
check_suite -p aleph-client full_event_queues_report_loss_and_still_deliver_rpc_reply
check_suite -p shared-ui-logic --features panel session_plan::
check_suite -p shared-ui-logic --features panel transcript::chat_panel::
check_suite -p aleph-tui -- tasks_panel tui::history_tests:: reverse_scratchpad_receipts_do_not_regress
for name in current_session_update_clears_deleted_plan_and_rejects_late_history \
            cwd_command_current_plan_and_reconnect_denials_clear_but_timeouts_retain \
            stale_denials_do_not_clear_a_new_generation_or_a_draft \
            tasks_panel_reattaches_after_same_key_is_accepted_again \
            tasks_panel_renders_only_the_objective_without_a_toggle \
            reverse_scratchpad_receipts_do_not_regress; do
    grep -Fq "::$name ... ok" "$log" || { echo "Missing passing TUI test $name" >&2; exit 1; }
done
