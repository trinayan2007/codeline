"""Redirects and HTTP errors through OpenerDirector behave like the unmodified library (offline)."""
import os, sys
sys.path.insert(0, os.path.dirname(__file__))
from _probe import same, main

PROBE = r'''
import io, urllib.request, urllib.error, email.message
class Fake(urllib.request.BaseHandler):
    handler_order = 100
    def http_open(self, req):
        url = req.full_url
        hdrs = email.message.Message()
        if url.endswith("/start"):
            code, hdrs["Location"] = 302, "http://h/middle"
        elif url.endswith("/middle"):
            code, hdrs["Location"] = 301, "http://h/final"
        elif url.endswith("/see"):
            code, hdrs["Location"] = 303, "http://h/final"
        elif url.endswith("/missing"):
            code = 404
        elif url.endswith("/teapot"):
            code = 418
        else:
            code = 200
        r = urllib.request.addinfourl(io.BytesIO(b"body " + url.encode()), hdrs, url, code)
        r.msg = "msg"
        return r
for path in ("start", "see", "final", "missing", "teapot"):
    op = urllib.request.build_opener(Fake)
    try:
        r = op.open("http://h/" + path)
        print(path, getattr(r, "status", r), r and r.geturl(), r and r.read())
    except urllib.error.HTTPError as e:
        print(path, "HTTPError", e.code, e.url)
op = urllib.request.OpenerDirector()
for h in (Fake(), urllib.request.HTTPErrorProcessor(), urllib.request.HTTPRedirectHandler(),
          urllib.request.HTTPDefaultErrorHandler()):
    op.add_handler(h)
print(sorted(map(str, op.handle_error["http"])))
print(sorted(op.handle_open), sorted(op.process_response))
'''
main([lambda r: same(r, PROBE, "urllib")])
