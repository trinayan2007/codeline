; Sharingan tags query — JavaScript / JSX
; See python.scm for capture conventions.

; --- definitions ---
(function_declaration
  name: (identifier) @name) @def.function

(class_declaration
  name: (identifier) @name) @def.class

; methods of classes only — an object literal's methods belong to the
; object (its const), not to the file as orphan methods
(class_body
  (method_definition
    name: (property_identifier) @name) @def.method)

; top-level constants: `const API_URL = "x"` / `export const LIMIT = 5`
; (arrow/function values are also captured as functions below; extract keeps
; the more specific kind when both match one declarator)
(program
  (lexical_declaration
    (variable_declarator
      name: (identifier) @name) @def.constant))
(program
  (export_statement
    (lexical_declaration
      (variable_declarator
        name: (identifier) @name) @def.constant)))

; const foo = (...) => {...}  and  const foo = function () {...}
(variable_declarator
  name: (identifier) @name
  value: (arrow_function)) @def.function

(variable_declarator
  name: (identifier) @name
  value: (function_expression)) @def.function

; class Foo extends Bar
(class_declaration
  name: (identifier) @name
  (class_heritage (identifier) @heritage.extends)) @def.class

; --- constructor bindings: const x = new ClassName() ---
(variable_declarator
  name: (identifier) @bind.var
  value: (new_expression
    constructor: (identifier) @bind.ctor))

(assignment_expression
  left: (identifier) @bind.var
  right: (new_expression
    constructor: (identifier) @bind.ctor))

; this.repo = new UserRepo()
(assignment_expression
  left: (member_expression) @bind.var
  right: (new_expression
    constructor: (identifier) @bind.ctor))

; --- imports ---
; import { name } from './module'
(import_statement
  (import_clause
    (named_imports
      (import_specifier
        name: (identifier) @name)))
  source: (string (string_fragment) @module)) @ref.import

; import { x as y } — binds y, targets x
(import_statement
  (import_clause
    (named_imports
      (import_specifier
        name: (identifier) @target
        alias: (identifier) @name)))
  source: (string (string_fragment) @module)) @ref.import

; import Name from './module'
(import_statement
  (import_clause (identifier) @name)
  source: (string (string_fragment) @module)) @ref.import

; --- re-exports (barrel files) ---
(export_statement
  (export_clause
    (export_specifier
      name: (identifier) @name))
  source: (string (string_fragment) @module)) @ref.reexport

(export_statement
  source: (string (string_fragment) @module)) @ref.reexport

; --- call sites ---
(call_expression
  function: (identifier) @name) @ref.call

; method call: import facts must not apply; receiver captured for this/binding
; recognition
(call_expression
  function: (member_expression
    object: (_) @receiver
    property: (property_identifier) @name)) @ref.method

; --- every declaration/assignment: derive a type from the value, or clear one ---
(variable_declarator
  name: (identifier) @bind.var
  value: (_) @bind.value)

(assignment_expression
  left: (identifier) @bind.var
  right: (_) @bind.value)

; --- rebinding forms with no readable type: each hides any outer binding ---
(formal_parameters (identifier) @bind.clear)
(formal_parameters (assignment_pattern left: (identifier) @bind.clear))
(arrow_function parameter: (identifier) @bind.clear)
(for_in_statement left: (identifier) @bind.clear)
(catch_clause parameter: (identifier) @bind.clear)
