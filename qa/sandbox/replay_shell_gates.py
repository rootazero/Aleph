"""Replay the checked-out Shell gates against libtest logs and negative controls."""

import argparse
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap


WORKFLOW = Path(__file__).resolve().parents[2] / '.github/workflows/aleph-core-ci.yml'


def gates():
    marker = '          require_shell_tests() {'
    source = WORKFLOW.read_text().split(marker, 1)[1].split('\n\n', 1)[0]
    body, calls = textwrap.dedent(marker + source).split('\n}\n', 1)
    function = body + '\n}\nrequire_shell_tests "$@"\n'
    commands = re.findall(r'^\s*require_shell_tests "\$RUNNER_TEMP/([\w.-]+)" (.*)$',
                          calls.replace('\\\n', ' '), re.MULTILINE)
    output = {name: args.split() for name, args in commands}
    if list(output) != ['core.log', 'slot.log', 'client.log', 'desktop-shell.log', 'shell-ipc.log']:
        raise ValueError('unexpected Shell gate layout')
    for names in output.values():
        if not names or len(names) != len(set(names)) or not all(re.fullmatch(r'[a-z0-9_:]+', n) for n in names):
            raise ValueError('empty, duplicated or malformed Shell gate')
    desktop = next(line for line in calls.splitlines() if 'tee "$RUNNER_TEMP/desktop-shell.log"' in line)
    filters = desktop.split('--lib', 1)[1].split('|', 1)[0].split()
    if filters[:1] == ['--']:
        filters = filters[1:]
    if filters:
        for name in output['desktop-shell.log']:
            if not any(pattern in name for pattern in filters):
                raise ValueError(f'Desktop CI filters exclude {name}')
    output['mac_core.log'] = [
        'gateway::desktop_capability::provider::tests::shell_operator_cold_management_never_launches_or_survives_a_provider_transition',
        'gateway::desktop_capability::shell_auth::tests::native_handoff_never_starts_a_cold_helper',
        'gateway::desktop_capability::provider::tests::native_offer_busy_before_publication_is_retryable',
        'gateway::desktop_capability::shell_auth::tests::native_offer_rejects_a_replacement_with_the_same_selector',
        'gateway::desktop_capability::shell_auth::tests::native_offer_cannot_publish_an_approval_after_replacement_or_retirement',
    ]
    output['mac_desktop.log'] = [
        'shell_auth::identity::macos::keys::local::tests::cancelled_enrollment_drains_the_worker_before_provider_shutdown',
        'shell_auth::identity::macos::keys::local::tests::retired_enrollment_never_opens_a_key_or_holds_the_surface',
        'shell_auth::identity::macos::keys::authentication::tests::macos_authentication_identifies_the_selected_binding',
        'shell_auth::identity::macos::keys::authentication::tests::macos_cancellation_invalidates_the_active_authentication_context',
        'shell_auth::identity::release::tests::shell_auth_macos_requires_a_fixed_root_and_exact_role_path',
        'shell_auth::enrollment::wire::tests::busy_management_retry_checks_peer_without_requesting_a_credential',
        'shell_auth::enrollment::wire::tests::verified_reopen_survives_a_transition_during_the_ready_frame',
        'shell_auth::enrollment::wire::tests::macos_enrollment_keeps_isolation_after_core_cancels_until_host_returns',
        'shell_auth::enrollment::wire::tests::management_connection_rejects_enrollment_hidden_in_alternatives',
    ]
    output['bins.log'] = [
        'commands::start::capability_init::tests::actual_startup_and_raw_registration_share_the_factory_arc',
        'commands::start::tests::disabled_startup_does_not_construct_diagnostic_control',
        'commands::start::shell_enrollment::tests::only_a_new_explicit_request_wakes_a_live_launch',
        'commands::start::shell_enrollment::tests::interrupted_reopen_waits_for_another_explicit_request',
    ]
    output['nsh.log'] = [
        'local_service::shell_enrollment::initial_transport_expiry_keeps_only_a_live_launch_recoverable',
        'local_service::tests::a_failed_probe_disables_restart_but_does_not_retire_the_same_live_child',
        'local_service::tests::a_queued_restart_waits_for_the_status_reader_after_hello',
        'shell_operator::tests::protected_store_recovery_requires_a_new_explicit_exchange',
        'local_service::tests::a_pending_readiness_check_does_not_retire_the_live_launch',
        'local_service::tests::losing_an_owned_core_retires_the_parked_menu_without_a_click',
        'shell_operator::tests::first_window_report_preserves_the_launch_choice_and_ignores_motion',
        'shell_operator::tests::hiding_then_showing_the_window_rejects_the_previous_exchange',
        'shell_operator::tests::leaving_during_reopen_cancels_before_loading_the_local_credential',
        'shell_operator::tests::retiring_a_menu_drops_the_idle_rendezvous_even_if_a_stale_callback_survives',
        'shell_operator::tests::returning_local_keeps_only_the_right_to_request_a_fresh_exchange',
        'shell_operator::tests::shell_authority_menu_hides_retired_and_expired_offers_and_blocks_stale_clicks',
        'shell_operator::tests::shell_authority_menu_renders_exact_enroll_inspect_and_revoke_scopes',
        'shell_operator::tests::shell_authority_menu_selection_is_shared_once_and_hidden_after_use',
        'shell_operator::tests::shell_authority_only_reports_to_the_original_local_view',
        'shell_operator::tests::shell_authority_reopen_requires_a_fresh_exchange_and_a_live_local_view',
        'shell_operator::tests::shell_result_lives_through_menu_refresh_and_ends_with_the_window',
    ]
    return function, output


def replay(function, names, log):
    lines = log.read_text().splitlines(keepends=True)
    selected = [line for line in lines if line.startswith('test ') and line[5:].split(' ', 1)[0] in names]
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / 'selected.log'

        def check(rows, missing=None):
            path.write_text(''.join(rows))
            process = subprocess.run(['bash', '-c', function, 'gate', str(path), *names],
                                     capture_output=True, text=True)
            if missing is None:
                if process.returncode:
                    raise ValueError(process.stderr)
            elif process.returncode != 1 or process.stderr.strip() != f'Missing Shell pass {missing}':
                raise ValueError(f'gate failed to reject {missing}: {process.stderr}')

        check(selected)
        for name in names:
            passed = f'test {name} ... ok\n'
            if selected.count(passed) != 1:
                raise ValueError(f'expected one pass for {name}')
            without = [line for line in selected if line != passed]
            check(without, name)
            check([*without, f'test {name} ... ignored\n'], name)
    print(f'{log.name}: {len(names)} passes, {2 * len(names)} negative controls rejected')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--mac-core', type=Path)
    parser.add_argument('--mac-desktop', type=Path)
    parser.add_argument('--core', type=Path)
    parser.add_argument('--slot', type=Path)
    parser.add_argument('--client', type=Path)
    parser.add_argument('--desktop', type=Path)
    parser.add_argument('--ipc', type=Path)
    parser.add_argument('--nsh', type=Path)
    parser.add_argument('--bins', type=Path)
    options = parser.parse_args()
    if not any(vars(options).values()):
        parser.error('supply at least one log')
    function, groups = gates()
    for group, filename in [('mac_core', 'mac_core.log'), ('mac_desktop', 'mac_desktop.log'),
                            ('core', 'core.log'), ('slot', 'slot.log'), ('client', 'client.log'),
                            ('desktop', 'desktop-shell.log'),
                            ('ipc', 'shell-ipc.log'), ('nsh', 'nsh.log'), ('bins', 'bins.log')]:
        if path := getattr(options, group):
            replay(function, groups[filename], path)
