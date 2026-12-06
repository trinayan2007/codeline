"""urllib.parse.quote gains a required keyword-only `strict`; every call to it
in Lib/ passes strict=False; no other function named quote changes; behavior
of everything that calls urllib.parse.quote is unchanged."""
import ast, os, sys
sys.path.insert(0, os.path.dirname(__file__))
from _probe import same, check_in_copy, main

SIG = r'''
import inspect, urllib.parse, shlex, quopri, email.quoprimime, email._parseaddr, email.utils
p = inspect.signature(urllib.parse.quote).parameters.get("strict")
assert p is not None and p.kind is inspect.Parameter.KEYWORD_ONLY, "quote has no keyword-only strict"
assert p.default is inspect.Parameter.empty, "strict must be required"
for f in (shlex.quote, quopri.quote, email.quoprimime.quote, email._parseaddr.quote):
    assert "strict" not in inspect.signature(f).parameters, f"{f.__module__}.quote was changed"
assert email.utils.quote is email._parseaddr.quote
try:
    urllib.parse.quote("a%zz b", strict=True)
    raise AssertionError("strict=True accepted a '%' not followed by two hex digits")
except ValueError:
    pass
assert urllib.parse.quote("a%41 b", strict=True) == "a%2541%20b", urllib.parse.quote("a%41 b", strict=True)
assert urllib.parse.quote("50%", strict=False) == "50%25"
'''

# Files and the call forms that reach urllib.parse.quote there.
TARGET = {
    "urllib/parse.py": {"quote"}, "wsgiref/util.py": {"quote"}, "urllib/request.py": {"quote"},
    "urllib/robotparser.py": {"urllib.parse.quote"}, "nturl2path.py": {"urllib.parse.quote"},
    "http/server.py": {"urllib.parse.quote"}, "http/cookiejar.py": {"urllib.parse.quote"},
    "http/cookies.py": {"urllib.parse.quote"}, "email/utils.py": {"urllib.parse.quote"},
    "email/_header_value_parser.py": {"urllib.parse.quote"},
}
# Calls that must stay as they are (other functions named quote).
OTHER = {"email/utils.py": {"quote"}, "shlex.py": {"quote"}, "quopri.py": {"quote"},
         "email/quoprimime.py": {"quote"}, "email/_parseaddr.py": {"quote"},
         "email/message.py": {"utils.quote"}, "venv/__init__.py": {"quote"},
         "idlelib/iomenu.py": {"shlex.quote"}}
MIN_CALLS = {"urllib/parse.py": 2, "wsgiref/util.py": 2, "urllib/request.py": 3,
             "urllib/robotparser.py": 1, "nturl2path.py": 2, "http/server.py": 1,
             "http/cookiejar.py": 1, "http/cookies.py": 1, "email/utils.py": 1,
             "email/_header_value_parser.py": 2}

def calls(tree, forms):
    for n in ast.walk(tree):
        if isinstance(n, ast.Call):
            f = n.func
            name = f.id if isinstance(f, ast.Name) else ast.unparse(f) if isinstance(f, ast.Attribute) else None
            if name in forms:
                yield n

def static(repo):
    lib = os.path.join(repo, "Lib")
    for rel, forms in TARGET.items():
        tree = ast.parse(open(os.path.join(lib, rel)).read())
        found = list(calls(tree, forms))
        if len(found) < MIN_CALLS[rel]:
            return False, f"{rel}: expected {MIN_CALLS[rel]} calls to urllib.parse.quote, found {len(found)}"
        for c in found:
            if not any(k.arg == "strict" for k in c.keywords):
                return False, f"{rel}:{c.lineno} calls urllib.parse.quote without strict"
    for rel, forms in OTHER.items():
        if not os.path.exists(os.path.join(lib, rel)):
            continue
        tree = ast.parse(open(os.path.join(lib, rel)).read())
        for c in calls(tree, forms):
            if any(k.arg == "strict" for k in c.keywords):
                return False, f"{rel}:{c.lineno} passes strict to a different quote()"
    return True, ""

PROBE = r'''
import urllib.parse, urllib.request, urllib.robotparser, nturl2path, http.cookiejar, http.cookies
import wsgiref.util, email.utils, email.policy, email.message, io, shlex
print(urllib.parse.quote_plus("a b/c?d=é"), urllib.parse.quote_plus(b"x y"))
print(urllib.parse.urlencode({"q": "a b", "é": "/"}), urllib.parse.urlencode({"k": ["1 2", "3"]}, doseq=True))
env = {"wsgi.url_scheme": "http", "HTTP_HOST": "h", "SCRIPT_NAME": "/app x", "PATH_INFO": "/p q;r"}
print(wsgiref.util.request_uri(env), wsgiref.util.application_uri(env))
rl = urllib.robotparser.RuleLine("/a b/é", True); print(rl.path)
print(nturl2path.pathname2url(r"C:\dir x\fé.txt"), nturl2path.pathname2url(r"\\host\share x\f"))
print(urllib.request.pathname2url("/tmp/a b/é"))
print(http.cookiejar.escape_path("/a b/é%2f"))
m = http.cookies.SimpleCookie(); m["k"] = "v"; print(m.js_output())
print(email.utils.encode_rfc2231("naïve file.txt", "utf-8", "en"), email.utils.quote('a"b'))
msg = email.message.EmailMessage(policy=email.policy.default)
msg.set_content("x"); msg.add_attachment(b"d", maintype="application", subtype="octet-stream", filename="résumé finale très longue " * 4)
msg.set_boundary("BOUND"); print(repr(msg.as_string()))
print(shlex.quote("a b"), email.message.Message()._get_params_preserve if False else "")
class Fake(urllib.request.BaseHandler):
    handler_order = 100
    def http_open(self, req):
        import email.message as em
        h = em.Message(); u = req.full_url
        if u.endswith("/start"):
            code, h["Location"] = 302, "/nëxt pätH?a=b c"
        else:
            code = 200
        r = urllib.request.addinfourl(io.BytesIO(b"x"), h, u, code); r.msg = "m"; return r
print(urllib.request.build_opener(Fake).open("http://h/start").geturl())
'''
main([lambda r: check_in_copy(r, SIG), static, lambda r: same(r, PROBE, "urllib")])
