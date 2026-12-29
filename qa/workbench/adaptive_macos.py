"""Darwin-only observation of the release shell and the paired Chrome process."""
import atexit
import base64
import ctypes
import io
import json
import os
import platform
import select
import subprocess
import tempfile
import threading
import time
from functools import lru_cache
from pathlib import Path

HERE = Path(__file__).resolve().parent
SOURCES = [HERE / 'macos.swift', HERE / 'adaptive_macos.swift']
CHROME = '/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'


def compile_helper(cache, sources, binary):
    subprocess.run(['swiftc', '-parse-as-library', '-D', 'ADAPTIVE', '-target', platform.machine() + '-apple-macos14',
                    '-module-cache-path', cache / 'adaptive-swift-cache', *sources, '-o', binary], check=True)


@lru_cache(maxsize=1)
def probe():
    cache = HERE.parents[1] / 'target/qa'
    cache.mkdir(parents=True, exist_ok=True)
    temp = tempfile.TemporaryDirectory(dir=cache)
    binary = Path(temp.name) / 'observer'
    compile_helper(cache, SOURCES, binary)
    child = subprocess.Popen([binary], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    lock = threading.Lock()

    @atexit.register
    def close():
        child.stdin.close()
        try:
            child.wait(timeout=3)
        except subprocess.TimeoutExpired:
            child.kill()
            child.wait()
        child.stdout.close()
        temp.cleanup()

    def request(action, **kwargs):
        with lock:
            child.stdin.write(json.dumps(dict(action=action, **kwargs)).encode() + b'\n')
            child.stdin.flush()
            if not select.select([child.stdout], [], [], 120 if action == 'ocr' else 15)[0]:
                child.kill()
                raise RuntimeError('macOS 观测超时')
            result = json.loads(child.stdout.readline())
            if 'error' in result:
                raise RuntimeError(result['error'])
            return result
    return request


def recognize(image):
    data = io.BytesIO()
    image.save(data, format='PNG')
    result = probe()('ocr', png=base64.b64encode(data.getvalue()).decode('ascii'))
    return ''.join(result['text'].split())


def verify_ocr():
    from PIL import Image, ImageDraw, ImageFont
    image = Image.new('RGB', (200, 80), 'white')
    font = ImageFont.truetype('/System/Library/Fonts/Helvetica.ttc', 45)
    ImageDraw.Draw(image).text((8, 4), '3201', fill='black', font=font)
    if recognize(image) != '3201':
        raise RuntimeError('Vision 未通过离线数字识别校验')


def gpu_identity(gpu):
    renderer = gpu['auxAttributes']['glRenderer']
    status = gpu['featureStatus']['gpu_compositing']
    if status != 'enabled' or not renderer or any(k in renderer.lower() for k in ('swiftshader', 'software', 'llvmpipe')):
        raise ValueError('Chrome 未启用硬件合成')
    return {'renderer': renderer, 'compositing': status}


def process(pid, executable):
    import psutil
    client = psutil.Process(pid)
    if client.uids().effective != os.getuid() or not Path(client.exe()).samefile(executable):
        raise RuntimeError('测试进程身份不符')
    return client


def attach(panel, executable, *, min_width=640, native=False):
    panel.client = process(panel.pid, executable)
    panel.created_filetime = round((panel.client.create_time() + 11644473600) * 10_000_000)
    panel.observer = probe()
    if native and (panel.child.pid != panel.pid or panel.child.poll() is not None):
        raise RuntimeError('原生测试进程已变化')
    geometry = panel.observer('attach', pid=panel.pid, minWidth=min_width, native=native)
    if native:
        geometry['resampling'] = 'BOX'
        native_scale(geometry)
    if panel.run['conditions'].setdefault('mac_window', geometry) != geometry:
        raise RuntimeError('测试窗口大小不一致')
    panel.check()


def check(panel):
    if not panel.client.is_running() or panel.gateway.poll() is not None:
        raise RuntimeError('测试进程已退出')
    panel.observer('check')


def resources(panel):
    panel.check()
    client = panel.client
    # Darwin rusage_info_v2 has a 16-byte UUID followed by 18 uint64 fields.
    usage = (ctypes.c_uint64 * 20)()
    if ctypes.CDLL('/usr/lib/libproc.dylib', use_errno=True).proc_pid_rusage(client.pid, 2, ctypes.byref(usage)):
        raise OSError(ctypes.get_errno(), 'proc_pid_rusage')
    cpu = client.cpu_times()
    return dict(time_ms=time.monotonic_ns() / 1e6, handles=client.num_fds(), working_set_bytes=client.memory_info().rss,
                cpu_ms=(cpu.user + cpu.system) * 1000,
                process_io=dict(ReadTransferCount=usage[-2], WriteTransferCount=usage[-1]))


def native_scale(geometry):
    scale = geometry.get('pixel_scale')
    if (type(scale) is not int or scale <= 0 or geometry.get('resampling') != 'BOX'
            or geometry.get('pixel_size') != [n * scale for n in geometry['size']]):
        raise ValueError('macOS 原始分辨率或缩小算法不符')
    return scale


def screen(panel, region=None):
    from PIL import Image
    panel.check()
    conditions = panel.run['conditions']
    geometry = conditions['mac_window']
    scale = native_scale(geometry) if conditions['host'] == 'macos' else 1
    width, height = geometry['size']
    if region is not None:
        x, y, w, h = region
        if x < 0 or y < 0 or w <= 0 or h <= 0 or x + w > width or y + h > height:
            raise ValueError('macOS 截图区域越界')
        width, height = w, h
        result = panel.observer('screen', region=region)
    else:
        result = panel.observer('screen')
    raw = base64.b64decode(result['png'], validate=True)
    image = Image.open(io.BytesIO(raw)).convert('RGB')
    if image.size != (width * scale, height * scale):
        raise ValueError('macOS 原始画面尺寸异常')
    if scale != 1:
        image = image.resize((width, height), Image.Resampling.BOX)
    if region is None and image.getcolors(1) is not None:
        raise ValueError('macOS 画面空白')
    return image
