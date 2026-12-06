"""HelpFormatter.format_help renamed to render_help; every other format_help kept; output unchanged."""
import os, sys
sys.path.insert(0, os.path.dirname(__file__))
from _probe import same, check_in_copy, main

NAMES = r'''
import argparse, optparse
assert hasattr(argparse.HelpFormatter, "render_help"), "HelpFormatter.render_help missing"
assert "format_help" not in vars(argparse.HelpFormatter), "HelpFormatter.format_help still defined"
assert hasattr(argparse.HelpFormatter._Section, "format_help"), "_Section.format_help was renamed"
assert "format_help" in vars(argparse.ArgumentParser), "ArgumentParser.format_help was renamed"
assert hasattr(optparse.OptionParser, "format_help"), "optparse changed"
'''
PROBE = r'''
import argparse, io, contextlib, mimetypes
def show(fn):
    buf = io.StringIO()
    try:
        with contextlib.redirect_stdout(buf), contextlib.redirect_stderr(buf):
            fn()
    except SystemExit as e:
        buf.write(f"<exit {e.code}>")
    print(repr(buf.getvalue()))
for fc in (argparse.HelpFormatter, argparse.RawDescriptionHelpFormatter,
           argparse.ArgumentDefaultsHelpFormatter):
    p = argparse.ArgumentParser(prog="tool", description="Does things.\n  indented",
                                epilog="the end", formatter_class=fc, color=False)
    p.add_argument("--count", type=int, default=3, help="how many")
    p.add_argument("--version", action="version", version="%(prog)s 1.0")
    g = p.add_argument_group("extra", "group text")
    g.add_argument("name", type=str, help="a name")
    sub = p.add_subparsers(dest="cmd", help="commands")
    s1 = sub.add_parser("run", help="run it")
    s1.add_argument("--fast", action="store_true")
    print(repr(p.format_help()))
    print(repr(p.format_usage()))
    print(repr(s1.format_help()))
    show(lambda: p.parse_args(["--version"]))
    show(lambda: p.parse_args(["x", "run", "-h"]))
    show(lambda: p.parse_args(["--count", "nope", "x"]))
    show(p.print_help)
show(lambda: mimetypes._parse_args(["-h"]))
'''
main([lambda r: check_in_copy(r, NAMES), lambda r: same(r, PROBE, "argparse")])
