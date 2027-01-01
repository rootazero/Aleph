// Run in an empty private directory, then run with "duplicate" and expect exit 2.
#define WIN32_LEAN_AND_MEAN
#include <windows.h>

static const WCHAR *pending;
static BOOL WINAPI inspect_write(HANDLE file, LPCVOID data, DWORD size, LPDWORD written,
                                 LPOVERLAPPED overlapped) {
    if (pending) {
        HANDLE reader = CreateFileW(pending, GENERIC_READ, FILE_SHARE_READ, NULL,
                                    OPEN_EXISTING, 0, NULL);
        if (reader != INVALID_HANDLE_VALUE) ExitProcess(3);
        DWORD error = GetLastError();
        if (error != ERROR_FILE_NOT_FOUND) ExitProcess(error);
        pending = NULL;
    }
    return WriteFile(file, data, size, written, overlapped);
}

#define WriteFile inspect_write
#define mainCRTStartup peer_startup
#include "community_process_windows.c"
#undef mainCRTStartup
#undef WriteFile

static void verify(const WCHAR *name, const char *text) {
    pending = name;
    observe(name, text);
    check(!pending);
    HANDLE reader = CreateFileW(name, GENERIC_READ, FILE_SHARE_READ, NULL, OPEN_EXISTING, 0, NULL);
    char bytes[32];
    DWORD n;
    check(reader != INVALID_HANDLE_VALUE);
    check(ReadFile(reader, bytes, sizeof bytes, &n, NULL) && n == (DWORD)lstrlenA(text));
    for (DWORD i = 0; i < n; ++i) check(bytes[i] == text[i]);
    check(CloseHandle(reader));
}

int main(int argc, char **argv) {
    if (argc == 2 && !lstrcmpA(argv[1], "duplicate")) {
        observe(L"pid", "replacement");
        return 4;
    }
    verify(L"pid", "123");
    verify(L"hello", "");
    verify(L"request", "{\"execution_id\":\"abc\"}");
    verify(L"cancelled", "abc");
    return 0;
}
