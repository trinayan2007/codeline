; Sharingan tags query — CSS
; See python.scm for capture conventions.
; CSS has no calls or imports in the code-intelligence sense (an @import is a
; file reference, not a symbol reference) — this just gives rules a browsable
; name, keyed off their first class/id/tag selector.

(rule_set
  (selectors
    (class_selector
      (class_name) @name) .)) @def.rule

(rule_set
  (selectors
    (id_selector
      (id_name) @name) .)) @def.rule

(rule_set
  (selectors
    (tag_name) @name .)) @def.rule
