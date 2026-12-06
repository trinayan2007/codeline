"""Probe for the email tasks: parses and serializes headers that go through
unstructured parsing, message ids, dates and encoded-word folding."""
PROBE = r'''
import email, email.policy
from email.message import EmailMessage
from email import message_from_string
subjects = [
    "plain ascii subject",
    "=?utf-8?q?caf=C3=A9?= and =?utf-8?b?w7xiZXI=?= mixed",
    "café " * 30,
    "日本語の件名 " * 12,
    "x" * 70 + " über " + "y" * 90,
    "short é",
    "a" * 200,
    ("wordé " * 5 + "plain " * 10) * 3,
]
for maxlen in (78, 40, 120):
    pol = email.policy.default.clone(max_line_length=maxlen)
    for s in subjects:
        m = EmailMessage(policy=pol)
        m["Subject"] = s
        m["Message-ID"] = "<abc.123@example.com>"
        m["References"] = "<a@b> <c@d> not-an-id"
        m["Date"] = "Mon, 20 Nov 1995 19:12:08 -0500"
        m.set_content("body")
        out = m.as_string()
        print(repr(out))
        print(max(len(l) for l in out.splitlines()))
raw = ("Subject: =?utf-8?q?hello_w=C3=B6rld?= tail\nMessage-ID: <not valid\n"
       "In-Reply-To: <x@y> junk\nDate: bogus date\n\nbody\n")
m = message_from_string(raw, policy=email.policy.default)
for k in ("Subject", "Message-ID", "In-Reply-To", "Date"):
    h = m[k]
    print(k, repr(str(h)), [type(d).__name__ for d in h.defects])
'''
