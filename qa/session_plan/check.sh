#!/usr/bin/env bash
# Reuse the CI Core test log. A missing or renamed test must fail the gate.
set -euo pipefail
log=$(mktemp)
trap 'rm -f "$log"' EXIT

check_suite() {
    cargo test --locked --lib "$@" | tee "$log"
    grep -Eq '^test result: ok. [1-9][0-9]* passed' "$log"
}

core_tests=(
    failed_clear_preserves_session_binding unbound_write_denied_even_with_shared_handle
    numbers_survive_append_and_restart invalid_number_metadata_never_rewrites_the_file
    failed_registry_replace_preserves_the_durable_pair same_file_concurrent_edits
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
check_suite -p aleph-tui tasks_panel
