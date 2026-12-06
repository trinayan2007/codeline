"""Folded headers must match the unmodified library (and so respect max_line_length)."""
import os, sys
sys.path.insert(0, os.path.dirname(__file__))
from _probe import same, main
from email_probe import PROBE
main([lambda r: same(r, PROBE, "email")])
