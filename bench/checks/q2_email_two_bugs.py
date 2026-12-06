"""Parsing with policy.default matches the unmodified library: Q-encoded
words decode underscores to spaces, MIME parameter values keep their case."""
import os, sys
sys.path.insert(0, os.path.dirname(__file__))
from _probe import same, main
PROBE = r'''
import email, email.policy
raw = (b"Subject: =?utf-8?q?Hello_World_=C3=A9t=C3=A9?= and =?iso-8859-1?q?caf=E9_bar?=\r\n"
       b"From: =?utf-8?q?J=C3=B6rg_Smith?= <j@x.org>\r\n"
       b"Content-Type: multipart/mixed; boundary=\"XyZ\"; Charset=UTF-8\r\n\r\n"
       b"--XyZ\r\nContent-Type: text/plain; charset=\"UTF-8\"; Format=Flowed\r\n\r\nhi\r\n"
       b"--XyZ\r\nContent-Type: application/PDF; name=\"Report.PDF\"\r\n"
       b"Content-Disposition: attachment; filename=\"Report Final.PDF\"; Size=12\r\n\r\nxx\r\n--XyZ--\r\n")
m = email.message_from_bytes(raw, policy=email.policy.default)
print(repr(str(m["Subject"])), repr(str(m["From"])), m["From"].addresses)
print(dict(m["Content-Type"].params), m.get_boundary())
for p in m.iter_parts():
    print(p.get_content_type(), dict(p["Content-Type"].params), p.get_filename(),
          dict(p["Content-Disposition"].params) if p["Content-Disposition"] else None)
import email.header
print(email.header.decode_header("=?utf-8?q?a_b_c?="))
print(repr(m.as_string()[:200]))
'''
main([lambda r: same(r, PROBE, "email")])
