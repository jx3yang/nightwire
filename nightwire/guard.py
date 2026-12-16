"""Keep a supervised CLI in a dedicated process group tied to the worker's lifetime."""

import os
import select
import signal
import subprocess
import sys


def main():
    # Invoked by absolute path with -I -S, start_new_session and one private pipe.
    if os.getpid() != os.getpgrp() or os.getsid(0) != os.getpid():
        return 1
    fd = int(sys.argv[1])
    os.set_inheritable(fd, False)
    if select.select([fd], [], [], 0)[0]:
        return 1
    proc = subprocess.Popen(sys.argv[2:], close_fds=True)
    while proc.poll() is None:
        if select.select([fd], [], [], 0.15)[0]:
            # EOF means the bot died without reaching its normal cancellation cleanup.
            os.killpg(os.getpid(), signal.SIGKILL)
    return proc.returncode


if __name__ == "__main__":
    sys.exit(main())
