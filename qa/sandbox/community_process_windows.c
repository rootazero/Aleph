// Fixed QA peer. Only the local control file names an observation directory.
// Never interpret a program, argument, or path from a protocol frame.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

static char frame[1024 * 1024 + 1], control[32768], id[128];
static WCHAR directory[32768];
static HANDLE input, output;

static void check(BOOL ok) {
    if (!ok) ExitProcess(2);
}

static void write_all(HANDLE file, const char *text) {
    DWORD n, size = lstrlenA(text);
    check(WriteFile(file, text, size, &n, NULL) && n == size);
}

static void observe(const WCHAR *name, const char *text) {
    // Each peer owns a fresh directory. Publish only after releasing the exclusive handle.
    static const WCHAR staging[] = L"observation.tmp";
    HANDLE file = CreateFileW(staging, GENERIC_WRITE, 0, NULL, CREATE_NEW, FILE_ATTRIBUTE_NORMAL, NULL);
    check(file != INVALID_HANDLE_VALUE);
    write_all(file, text);
    check(CloseHandle(file));
    check(MoveFileW(staging, name));
}

static void receive(void) {
    DWORD n;
    for (DWORD i = 0; i < sizeof frame; ++i) {
        check(ReadFile(input, frame + i, 1, &n, NULL) && n == 1 && frame[i]);
        if (frame[i] == '\n') {
            frame[i] = 0;
            return;
        }
    }
    ExitProcess(2);
}

static void send_event(const char *type, const char *tail) {
    write_all(output, "{\"type\":\"");
    write_all(output, type);
    write_all(output, "\",\"execution_id\":\"");
    write_all(output, id);
    write_all(output, "\"");
    write_all(output, tail);
}

void mainCRTStartup(void) {
    static const char key[] = "\"execution_id\":\"";
    static char cancel[256];
    DWORD n, pid = GetCurrentProcessId();
    static char digits[12];
    char *p = digits + sizeof digits;
    *--p = 0;
    do { *--p = '0' + (char)(pid % 10); } while ((pid /= 10));
    input = GetStdHandle(STD_INPUT_HANDLE);
    output = GetStdHandle(STD_OUTPUT_HANDLE);
    check(!GetEnvironmentVariableW(L"ALEPH_HOME", NULL, 0) && !GetEnvironmentVariableW(L"PATH", NULL, 0)
        && !GetEnvironmentVariableW(L"HOME", NULL, 0) && !GetEnvironmentVariableW(L"USER", NULL, 0)
        && !GetEnvironmentVariableW(L"ALEPH_SESSION_ID", NULL, 0));
    HANDLE file = CreateFileW(L"control", GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    check(file != INVALID_HANDLE_VALUE && ReadFile(file, control, sizeof control, &n, NULL) && n < sizeof control);
    CloseHandle(file);
    char *path = control;
    while (*path && *path != '\n') ++path;
    check(*path == '\n');
    *path++ = 0;
    BOOL wait = !lstrcmpA(control, "wait"), pause = !lstrcmpA(control, "before-send");
    BOOL uncertain = !lstrcmpA(control, "unconfirmed");
    check(wait || pause || uncertain || !lstrcmpA(control, "ok"));
    check(MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, path, -1, directory, 32768) > 0);
    check(SetCurrentDirectoryW(directory));
    observe(L"pid", p);
    receive();
    check(!lstrcmpA(frame, "{\"type\":\"hello\",\"protocol\":\"aleph.sandbox.v1\",\"id\":\"demo\"}"));
    if (pause) {
        observe(L"hello", "");
        for (int i = 0; GetFileAttributesW(L"continue") == INVALID_FILE_ATTRIBUTES; ++i) {
            check(i < 2000);
            Sleep(10);
        }
    }
    write_all(output, "{\"type\":\"ready\",\"protocol\":\"aleph.sandbox.v1\",\"id\":\"demo\","
        "\"modes\":[\"bash\",\"code_exec\"],\"policy_features\":[\"filesystem\",\"protected_paths\","
        "\"subprocess\",\"resource_limits\",\"environment\",\"stdin\",\"network_none\",\"network_allow_hosts\","
        "\"network_allow_all\",\"network_loopback_ports\",\"local_binding\"]}\n");
    receive();
    observe(L"request", frame);
    char *start = frame;
    while (*start) {
        for (n = 0; key[n] && start[n] == key[n]; ++n) {}
        if (!key[n]) break;
        ++start;
    }
    check(*start != 0);
    start += sizeof key - 1;
    for (n = 0; start[n] != '"'; ++n) {
        char c = start[n];
        check(n < sizeof id - 1 && ((c >= 'a' && c <= 'z') || (c >= 'A' && c <= 'Z')
            || (c >= '0' && c <= '9') || c == '-' || c == '_'));
        id[n] = c;
    }
    check(n > 0);
    send_event("started", "}\n");
    if (wait) {
        receive();
        lstrcpyA(cancel, "{\"type\":\"cancel\",\"execution_id\":\"");
        lstrcatA(cancel, id);
        lstrcatA(cancel, "\"}");
        check(!lstrcmpA(frame, cancel));
        observe(L"cancelled", id);
    } else {
        for (int i = 0; i < 128; ++i)
            send_event("output", ",\"stream\":\"stdout\",\"bytes_base64\":\"YWJjZGVm\"}\n");
        send_event("output", ",\"stream\":\"stderr\",\"bytes_base64\":\"AP8=\"}\n");
    }
    send_event("finished", wait ? ",\"status\":{\"type\":\"cancelled\"}" : ",\"status\":{\"type\":\"exited\",\"exit_code\":0}");
    write_all(output, uncertain ? ",\"cleanup\":\"unconfirmed\"" : ",\"cleanup\":\"confirmed\"");
    write_all(output, ",\"stdout_truncated_bytes\":2,\"stderr_truncated_bytes\":0,\"drain_incomplete\":false}\n");
    ExitProcess(0);
}
