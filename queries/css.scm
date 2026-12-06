; Sharingan tags query — CSS
; See python.scm for capture conventions.
; Only rules are captured; CSS has no calls, and @import is not captured.

; Every rule, including rules inside @media. extract names it from its first
; selector: the first class or id in it (`.card .title` → card, `#main > p` →
; main), else the selector itself (`:root`, `a:hover`).
(rule_set
  (selectors . (_) @name)) @def.rule
