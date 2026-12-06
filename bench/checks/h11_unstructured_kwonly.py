"""get_unstructured gains a required keyword-only `encoded_words`; behavior unchanged."""
import os, sys
sys.path.insert(0, os.path.dirname(__file__))
from _probe import same, check_in_copy, main
from email_probe import PROBE

SIG = r'''
import inspect
from email import _header_value_parser as p
prm = inspect.signature(p.get_unstructured).parameters
e = prm.get("encoded_words")
assert e is not None and e.kind is inspect.Parameter.KEYWORD_ONLY, "no keyword-only encoded_words"
assert e.default is inspect.Parameter.empty, "encoded_words must be required"
'''
main([lambda r: check_in_copy(r, SIG), lambda r: same(r, PROBE, "email")])
