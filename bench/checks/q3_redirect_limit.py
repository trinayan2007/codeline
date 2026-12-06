"""Request(max_redirections=N) limits the whole redirect chain started by that
request; existing redirect behavior is unchanged."""
import os, sys
sys.path.insert(0, os.path.dirname(__file__))
from _probe import same, check_in_copy, main
FEATURE = r'''
import io, urllib.request, urllib.error, email.message
class Chain(urllib.request.BaseHandler):
    handler_order = 100
    def http_open(self, req):
        h = email.message.Message(); n = int(req.full_url.rsplit("/", 1)[1])
        if n > 0:
            code, h["Location"] = 302, "http://h/%d" % (n - 1)
        else:
            code = 200
        r = urllib.request.addinfourl(io.BytesIO(b"ok"), h, req.full_url, code); r.msg = "m"; return r
op = urllib.request.build_opener(Chain)
def run(n, **kw):
    try:
        return op.open(urllib.request.Request("http://h/%d" % n, **kw)).geturl()
    except urllib.error.HTTPError as e:
        return "HTTPError %d" % e.code
assert urllib.request.Request("http://h/0").max_redirections is None
assert urllib.request.Request("http://h/0", max_redirections=3).max_redirections == 3
assert run(3) == "http://h/0", run(3)
assert run(9) == "http://h/0", run(9)
assert run(11) == "HTTPError 302", run(11)            # class default (10) still applies
assert run(2, max_redirections=2) == "http://h/0", run(2, max_redirections=2)
assert run(3, max_redirections=2) == "HTTPError 302", run(3, max_redirections=2)
assert run(5, max_redirections=1) == "HTTPError 302", run(5, max_redirections=1)
assert run(12, max_redirections=20) == "http://h/0", run(12, max_redirections=20)   # can raise the limit
r = urllib.request.Request("http://h/3", max_redirections=2)
new = urllib.request.HTTPRedirectHandler().redirect_request(r, None, 302, "m", {}, "http://h/2")
assert new.max_redirections == 2, "redirect_request must carry the limit to the new Request"
'''
PROBE = open(os.path.join(os.path.dirname(__file__), "h14_urllib_redirect.py")).read().split("PROBE = r'''")[1].split("'''")[0]
main([lambda r: check_in_copy(r, FEATURE), lambda r: same(r, PROBE, "urllib")])
