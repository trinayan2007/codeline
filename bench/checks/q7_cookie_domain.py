"""CookieJar returns cookies exactly as the unmodified library does."""
import os, sys
sys.path.insert(0, os.path.dirname(__file__))
from _probe import same, main
PROBE = r'''
import http.cookiejar, urllib.request, email.message
class Resp:
    def __init__(self, headers):
        self._m = email.message.Message()
        for h in headers: self._m["Set-Cookie"] = h
    def info(self): return self._m
def run(policy):
    jar = http.cookiejar.CookieJar(policy)
    for url, hdrs in [("http://example.com/login", ["sid=1; Domain=example.com; Path=/", "host=2; Path=/"]),
                      ("http://www.example.com/", ["w=3; Domain=.example.com", "only=4"]),
                      ("http://a.b.example.org/x/y", ["deep=5; Domain=b.example.org; Path=/x"]),
                      ("http://localhost/", ["loc=6"])]:
        req = urllib.request.Request(url)
        jar.extract_cookies(Resp(hdrs), req)
    out = []
    for url in ["http://example.com/", "http://www.example.com/a", "http://evil-example.com/",
                "http://b.example.org/x/z", "http://a.b.example.org/x/", "http://c.example.org/x/",
                "http://localhost/", "http://localhost.local/"]:
        req = urllib.request.Request(url)
        jar.add_cookie_header(req)
        out.append((url, req.get_header("Cookie")))
    return out, sorted((c.name, c.domain, c.path) for c in jar)
print(run(http.cookiejar.DefaultCookiePolicy()))
print(run(http.cookiejar.DefaultCookiePolicy(strict_ns_domain=http.cookiejar.DefaultCookiePolicy.DomainStrict)))
print(run(http.cookiejar.DefaultCookiePolicy(rfc2965=True)))
'''
main([lambda r: same(r, PROBE, "http")])
