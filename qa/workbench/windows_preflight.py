"""Read-only Windows workbench prerequisites. Redirect stdout to save the JSON report."""
import argparse
import ctypes as C
import json
import os
from pathlib import PureWindowsPath
import re
import stat
import sys
from uuid import UUID


def interactive(info):
    return (0 < info['session'] < 0xffffffff and info['active'] and info['visible']
            and info['default'] and info['input'])


def desktop_info():
    import win32ts

    kernel = C.windll.kernel32
    user = C.windll.user32
    session = C.c_uint()
    if not kernel.ProcessIdToSessionId(os.getpid(), C.byref(session)):
        raise C.WinError()
    if session.value in (0, 0xffffffff):
        return dict(session=session.value)
    state = win32ts.WTSQuerySessionInformation(
        win32ts.WTS_CURRENT_SERVER_HANDLE, session.value, win32ts.WTSConnectState)
    user.GetProcessWindowStation.restype = user.GetThreadDesktop.restype = C.c_void_p
    station = user.GetProcessWindowStation()
    desktop = user.GetThreadDesktop(kernel.GetCurrentThreadId())

    def query(handle, index, value):
        if not user.GetUserObjectInformationW(C.c_void_p(handle), index, C.byref(value),
                                               C.sizeof(value), C.byref(C.c_uint())):
            raise C.WinError()
        return value

    # UOI_IO asks whether this thread's desktop currently receives input. A secure
    # lock screen or another input desktop must not qualify, even in an active session.
    return dict(session=session.value, active=state == win32ts.WTSActive,
                visible=bool(query(station, 1, (C.c_uint * 3)())[2] & 1),  # WSF_VISIBLE
                default=query(desktop, 2, C.create_unicode_buffer(256)).value.lower() == 'default',
                input=bool(query(desktop, 6, C.c_int()).value))


def hardware(adapter):
    name = (adapter['name'] or '').strip().lower()
    vendor, device = adapter['vendor'], adapter['device']
    # DXGI_ADAPTER_FLAG_REMOTE and SOFTWARE are both disqualifying.
    return (adapter['flags'] == 0 and 0 < (vendor or 0) < 0xffff and vendor != 0x1414
            and 0 < (device or 0) < 0xffff and bool(name)
            and not any(word in name for word in ('microsoft basic', 'software', 'swiftshader', 'warp')))


def dxgi_adapters():
    class Desc1(C.Structure):
        _fields_ = [('name', C.c_wchar * 128), ('vendor', C.c_uint), ('device', C.c_uint),
                    ('subsystem', C.c_uint), ('revision', C.c_uint), ('memory', C.c_size_t * 3),
                    ('luid', C.c_uint * 2), ('flags', C.c_uint)]

    def method(obj, slot, *args):
        table = C.cast(obj, C.POINTER(C.POINTER(C.c_void_p))).contents
        return C.WINFUNCTYPE(C.c_uint, C.c_void_p, *args)(table[slot])

    def check(hr):
        if hr:
            raise OSError(hr, 'DXGI call failed')

    factory = C.c_void_p()
    iid = UUID('770aae78-f26f-4dba-a829-253c83d1b387').bytes_le  # IDXGIFactory1
    check(C.windll.dxgi.CreateDXGIFactory1(iid, C.byref(factory)))
    adapters = []
    try:
        enum = method(factory, 12, C.c_uint, C.POINTER(C.c_void_p))  # EnumAdapters1
        while True:
            adapter = C.c_void_p()
            hr = enum(factory, len(adapters), C.byref(adapter))
            if hr == 0x887A0002:  # DXGI_ERROR_NOT_FOUND
                return adapters
            check(hr)
            try:
                desc = Desc1()
                check(method(adapter, 10, C.POINTER(Desc1))(adapter, C.byref(desc)))  # GetDesc1
                adapters.append(dict(name=desc.name, vendor=desc.vendor, device=desc.device,
                                     flags=desc.flags))
            finally:
                method(adapter, 2)(adapter)  # IUnknown::Release
    finally:
        method(factory, 2)(factory)


def check_chrome(path):
    # Only use a trusted test installation. Version resources identify the product,
    # but do not verify its signature or protect against concurrent file replacement.
    exe = PureWindowsPath(path)
    device = re.compile(r'(?:CON|PRN|AUX|NUL|CONIN\$|CONOUT\$|(?:COM|LPT)[1-9¹²³])', re.I)
    if (not re.fullmatch('[A-Za-z]:', exe.drive) or not exe.root
            or exe.name.lower() != 'chrome.exe' or str(exe) != path.replace('/', '\\')
            or any(part.endswith((' ', '.')) or re.search(r'[\x00-\x1f<>:"|?*]', part)
                   or device.fullmatch(part.partition('.')[0].rstrip(' '))
                   for part in exe.parts[1:])):
        raise ValueError('Expected an absolute local chrome.exe path')
    kernel = C.windll.kernel32
    if kernel.GetDriveTypeW(exe.anchor) != 3:
        raise ValueError('Expected a fixed local drive')
    # Check each parent before querying its child, including the drive root.
    kernel.GetFileAttributesW.restype = C.c_uint32
    for component in [*reversed(exe.parents), exe]:
        attrs = kernel.GetFileAttributesW(str(component))
        if (attrs in (0, 0xffffffff)
                or attrs & (stat.FILE_ATTRIBUTE_REPARSE_POINT | stat.FILE_ATTRIBUTE_DEVICE)
                or bool(attrs & stat.FILE_ATTRIBUTE_DIRECTORY) != (component != exe)):
            raise ValueError('Invalid local Chrome path component')

    from win32api import GetFileVersionInfo

    products = ('Google Chrome', 'Google Chrome for Testing')
    for language, charset in GetFileVersionInfo(path, r'\VarFileInfo\Translation'):
        prefix = f'\\StringFileInfo\\{language:04x}{charset:04x}\\'
        if (GetFileVersionInfo(path, prefix + 'ProductName') in products
                and GetFileVersionInfo(path, prefix + 'OriginalFilename').lower() == 'chrome.exe'
                and GetFileVersionInfo(path, prefix + 'CompanyName') == 'Google LLC'
                and re.fullmatch(r'[0-9]+(?:\.[0-9]+){3}',
                                 GetFileVersionInfo(path, prefix + 'ProductVersion'))):
            return
    raise ValueError('Unconfirmed Chrome product')


def chrome_info(path):
    check_chrome(path)
    from playwright.sync_api import sync_playwright

    # launch creates a temporary profile. No page or navigation is needed for CDP.
    with sync_playwright() as playwright:
        browser = playwright.chromium.launch(executable_path=path, headless=True,
                                             args=['--disable-background-networking',
                                                   '--host-resolver-rules=MAP * ~NOTFOUND'])
        try:
            gpu = browser.new_browser_cdp_session().send('SystemInfo.getInfo')['gpu']
            return dict(devices=[{k: device.get(k) for k in ('vendorId', 'deviceId', 'deviceString')}
                                 for device in gpu['devices']],
                        renderer=gpu['auxAttributes']['glRenderer'],
                        gpu_compositing=gpu['featureStatus']['gpu_compositing'])
        finally:
            browser.close()


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--chrome', help='Trusted local Chrome for headless diagnostics (signature not verified)')
    args = parser.parse_args(argv)
    report = dict(ready=False, performance_verified=False, errors={})
    if sys.platform != 'win32':
        report['errors']['platform'] = 'Windows required'
    else:
        probes = {'desktop': desktop_info, 'dxgi': dxgi_adapters}
        if args.chrome:
            probes['headless_diagnostic'] = lambda: chrome_info(args.chrome)
        for key, probe in probes.items():
            try:
                report[key] = probe()
            except Exception as error:
                # Exception messages can contain local paths or browser logs.
                report['errors'][key] = type(error).__name__
        report['ready'] = bool('desktop' in report and interactive(report['desktop'])
                               and any(map(hardware, report.get('dxgi', []))))
    print(json.dumps(report, indent=2))
    return 0 if report['ready'] else 1


if __name__ == '__main__':
    sys.exit(main())
