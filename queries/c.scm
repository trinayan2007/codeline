; Sharingan tags query — C
; See python.scm for capture conventions.
; No imports: #include doesn't bind a named symbol the way JS/Python imports
; do, and C has one global namespace per translation unit anyway — calls
; resolve by plain name matching, which is already honest for this language.

; --- definitions ---
; int add(int a, int b) { ... }
(function_definition
  declarator: (function_declarator
    declarator: (identifier) @name)) @def.function

; pointer-returning function: int *make_thing(...) { ... }
(function_definition
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (identifier) @name))) @def.function

(struct_specifier
  name: (type_identifier) @name
  body: (field_declaration_list)) @def.struct

(union_specifier
  name: (type_identifier) @name
  body: (field_declaration_list)) @def.union

(enum_specifier
  name: (type_identifier) @name
  body: (enumerator_list)) @def.enum

; typedef struct Foo Bar;  /  typedef int MyInt;
(type_definition
  declarator: (type_identifier) @name) @def.type

; --- call sites ---
(call_expression
  function: (identifier) @name) @ref.call
