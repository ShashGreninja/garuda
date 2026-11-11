"""E4: the policy password has no backoff or lockout. Each run allows 3 tries and a new run
starts fresh, so guesses are limited only by Argon2's cost. (WinSol's vault backs off after 3.)
"""

import os
import sys
import time

import pexpect

sys.path.insert(0, os.path.dirname(__file__))
from lib import Env, result, set_password  # noqa: E402

with Env() as env:
    set_password(env)
    guesses = 0
    t0 = time.time()
    for run in range(20):
        c = env.spawn("password", "change")
        c.logfile_read = None
        c.expect("Policy password")
        for n in range(3):
            c.sendline(f"wrong-guess-{guesses}")
            guesses += 1
            if n < 2:
                c.expect(rf"Wrong password \({n + 1}/3\)")
        c.expect([pexpect.EOF, "wrong policy password"])
        c.wait()
    dt = time.time() - t0
    rate = guesses / dt
    print(f"{guesses} wrong guesses in {dt:.1f} s ({rate:.1f}/s), no delay or lockout")
    result("E4 policy password brute force", rate >= 1, f"(~{rate * 86400:,.0f} guesses/day from one terminal)")
