; Sharingan tags query — HTML
; See python.scm for capture conventions.
; HTML has no calls — the useful "symbols" here are the landmarks a developer
; actually navigates by: elements with an `id`. `id="x"` and `class="x"` are
; shaped identically in the grammar, so distinguishing them needs the one
; text predicate extract.rs knows how to evaluate (#eq?).

(element
  (start_tag
    (attribute
      (attribute_name) @_attr
      (quoted_attribute_value (attribute_value) @name))
    (#eq? @_attr "id"))) @def.element
