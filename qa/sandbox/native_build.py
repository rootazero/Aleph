"""Run the isolated native Shell QA build with disk headroom on its target volume."""
import os
import shutil
import signal
import subprocess
import sys

# QA safety margins, not predictions of Cargo's peak consumption.
RESERVE = 2 * 1024**3
MIN_START = RESERVE + 2 * 1024**3


def free_bytes(path):
    return shutil.disk_usage(path).free


def build(argv, target, free=free_bytes):
    available = free(target)
    if available < MIN_START:
        raise RuntimeError(f'Insufficient disk space before build ({available} bytes free)')
    with subprocess.Popen(argv, start_new_session=os.name != 'nt') as child:
        try:
            while True:
                try:
                    return child.wait(timeout=0.25)
                except subprocess.TimeoutExpired:
                    available = free(target)
                    if available < RESERVE:
                        raise RuntimeError(f'Insufficient disk space during build ({available} bytes free)')
        finally:
            if child.poll() is None:
                if os.name == 'nt':
                    taskkill = os.path.join(os.environ['SystemRoot'], 'System32', 'taskkill.exe')
                    try:
                        subprocess.run([taskkill, '/PID', str(child.pid), '/T', '/F'], check=True, timeout=15)
                    except subprocess.CalledProcessError:
                        # The child can exit between poll and taskkill.
                        if child.poll() is None:
                            raise
                else:
                    os.killpg(child.pid, signal.SIGKILL)
                child.wait(timeout=15)


if __name__ == '__main__':
    if len(sys.argv) < 2 or not os.environ.get('CARGO_TARGET_DIR'):
        sys.exit('Set an isolated CARGO_TARGET_DIR and supply the build command.')
    sys.exit(build(sys.argv[1:], os.environ['CARGO_TARGET_DIR']))
