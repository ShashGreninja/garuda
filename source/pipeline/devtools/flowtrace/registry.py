"""Hooks: how a function gets logged.

Three ways, easiest first:

1. In the source:        @trace("qllm", "Extract the invoice fields")      (see `trace`)
                         point("gate", "Cap check", {"cap": cap})           (a value in the middle)
2. By name, no edit:     watch("pipeline.x.y:Class.method", "stage", "Title")
                         watch_all("pipeline.x.y:Class", "stage", prefix="_tool_")   (every match, now and future)
3. By hand:              @hook("pipeline.x.y:Class.method") def make(orig): ... return wrapper

2 and 3 go in a module under `flowtrace/hooks/`; every module there is loaded by `install()`.
A target that no longer exists logs a `meta` warning; it never stops the app.
"""
from __future__ import annotations

import functools
import importlib
import inspect
import sys
import time
from dataclasses import dataclass, field
from typing import Any, Callable

from . import core

PIPELINE = "pipeline"          # the wallet's pipeline process
INTERPRETER = "interpreter"    # the interpreter child (it also runs the Q-LLM)


@dataclass
class Hook:
    target: str                                  # "pkg.module:Func" or "pkg.module:Class.method"
    make: Callable[[Callable], Callable]         # orig -> wrapper
    roles: tuple[str, ...] = (PIPELINE,)
    expand: str | None = None                    # watch_all: method-name prefix; target is then "module:Class"
    note: str = ""


HOOKS: list[Hook] = []


def hook(target: str, roles: tuple[str, ...] = (PIPELINE,)):
    """Register `make(orig) -> wrapper` for `target`. The wrapper must call `orig` and return its result."""
    def deco(make):
        HOOKS.append(Hook(target, make, roles, note=getattr(make, "__name__", "")))
        return make
    return deco


def _call_view(sig: inspect.Signature | None, a: tuple, k: dict, skip_self: bool) -> dict:
    if sig is None:
        return {"args": list(a), **k}
    try:
        bound = sig.bind_partial(*a, **k)
    except TypeError:
        return {"args": list(a), **k}
    out = dict(bound.arguments)
    if skip_self:
        for name in ("self", "cls"):
            out.pop(name, None)
    return out


def wrapper_for(orig: Callable, stage: str, title: str, *, args: bool = True, result: bool = True,
                kind: str = "json") -> Callable:
    """The generic wrapper: one event per call with its arguments, result, time or error."""
    try:
        sig = inspect.signature(orig)
    except (TypeError, ValueError):
        sig = None
    skip_self = sig is not None and next(iter(sig.parameters), "") in ("self", "cls")

    @functools.wraps(orig)
    def traced(*a, **k):
        if not core.enabled():
            return orig(*a, **k)
        t0 = time.perf_counter()
        try:
            out = orig(*a, **k)
        except Exception as exc:
            core.emit(stage, f"{title}: FAILED", {**(_call_view(sig, a, k, skip_self) if args else {}),
                                                 "error": getattr(exc, "detail", None) or str(exc) or type(exc).__name__},
                      "error")
            raise
        data: dict[str, Any] = {}
        if args:
            data.update(_call_view(sig, a, k, skip_self))
        if result:
            data["returned"] = out
        data["seconds"] = round(time.perf_counter() - t0, 3)
        core.emit(stage, title, data, kind)
        return out

    traced.__flowtrace__ = True  # type: ignore[attr-defined]
    return traced


def trace(stage: str, title: str | None = None, *, args: bool = True, result: bool = True):
    """Decorator: log each call of this function (arguments, result, seconds, error) while FLOWTRACE is on."""
    def deco(fn):
        return wrapper_for(fn, stage, title or fn.__qualname__, args=args, result=result)
    return deco


def point(stage: str, title: str, data: Any = None, kind: str = "json") -> None:
    """Log a value from the middle of a function. Does nothing while FLOWTRACE is off."""
    core.emit(stage, title, data, kind)


def watch(target: str, stage: str, title: str | None = None, *, roles: tuple[str, ...] = (PIPELINE,),
          args: bool = True, result: bool = True) -> None:
    """Log every call of `target` without editing it."""
    name = title or target.split(":", 1)[1]
    HOOKS.append(Hook(target, lambda orig: wrapper_for(orig, stage, name, args=args, result=result), roles,
                      note=f"watch {stage}"))


def watch_all(cls_target: str, stage: str, *, prefix: str = "", roles: tuple[str, ...] = (PIPELINE,),
              args: bool = True, result: bool = True) -> None:
    """Log every method of a class whose name starts with `prefix` (including ones added later)."""
    HOOKS.append(Hook(cls_target, lambda orig: orig, roles, expand=prefix, note=f"watch_all {stage}"))
    _EXPAND[cls_target + "|" + prefix] = (stage, args, result)


_EXPAND: dict[str, tuple[str, bool, bool]] = {}


# ---- applying ------------------------------------------------------------------------------------
def _resolve(target: str):
    mod_name, _, path = target.partition(":")
    owner: Any = importlib.import_module(mod_name)
    parts = path.split(".")
    for p in parts[:-1]:
        owner = getattr(owner, p)
    return mod_name, owner, parts[-1]


def _apply_one(mod_name: str, owner: Any, name: str, make: Callable) -> bool:
    raw = inspect.getattr_static(owner, name)
    kind = type(raw) if isinstance(raw, (staticmethod, classmethod)) else None
    orig = raw.__func__ if kind else raw
    if getattr(orig, "__flowtrace__", False):
        return True
    new = make(orig)
    if new is orig:
        return True
    new.__flowtrace__ = True
    setattr(owner, name, kind(new) if kind else new)
    if inspect.ismodule(owner):                 # `from x import f` elsewhere kept the old function
        for m in list(sys.modules.values()):
            if m is not owner and getattr(m, "__name__", "").startswith("pipeline") and getattr(m, name, None) is orig:
                setattr(m, name, new)
    return True


def apply(role: str) -> list[str]:
    """Apply every hook for `role`. Returns the targets that could not be hooked."""
    missing: list[str] = []
    for h in HOOKS:
        if role not in h.roles:
            continue
        try:
            mod_name, owner, name = _resolve(h.target) if h.expand is None else _resolve(h.target + ".x")
            if h.expand is None:
                _apply_one(mod_name, owner, name, h.make)
            else:
                stage, args, result = _EXPAND[h.target + "|" + h.expand]
                for attr, val in list(vars(owner).items()):
                    if attr.startswith("_") and not h.expand.startswith("_"):
                        continue                         # no prefix means the public methods only
                    if attr.startswith(h.expand) and inspect.isfunction(getattr(val, "__func__", val)):
                        _apply_one(mod_name, owner, attr,
                                   lambda o, a=attr: wrapper_for(o, stage, f"{owner.__name__}.{a}", args=args, result=result))
        except Exception as exc:  # noqa: BLE001 - a moved function must not stop the app
            missing.append(f"{h.target} ({type(exc).__name__}: {exc})")
    return missing


def check_targets() -> list[str]:
    """Every registered target for every role that cannot be resolved (the test that catches a refactor)."""
    bad = []
    for h in HOOKS:
        try:
            _resolve(h.target) if h.expand is None else _resolve(h.target + ".x")
        except Exception as exc:  # noqa: BLE001
            bad.append(f"{h.target}: {type(exc).__name__}: {exc}")
    return bad
