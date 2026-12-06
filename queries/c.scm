; Sharingan tags query — C
; See python.scm for capture conventions.
; No import patterns: #include does not bind a named symbol, and calls resolve
; by plain name.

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

; double pointer return: int **make(...) { ... }
(function_definition
  declarator: (pointer_declarator
    declarator: (pointer_declarator
      declarator: (function_declarator
        declarator: (identifier) @name)))) @def.function

; macros: function-like ones are called like functions
(preproc_function_def
  name: (identifier) @name) @def.function

(preproc_def
  name: (identifier) @name
  value: (_)) @def.constant

; file-scope variables: static int counter = 0;
(translation_unit
  (declaration
    declarator: (init_declarator
      declarator: (identifier) @name)) @def.constant)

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
