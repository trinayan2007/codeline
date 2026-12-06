; Sharingan tags query — Python
; Capture conventions (shared by all query files):
;   @name                 identifier of the definition, callee, or imported name
;   @def.<kind>           a definition node (kind → SymbolKind::from_capture)
;   @ref.call             a bare call site
;   @ref.method           a call with a receiver, captured as @receiver
;   @ref.selfmethod       a call with an implicit `this` receiver
;   @ref.import           an import; @module is the source, @target the original
;                         name when aliased
;   @ref.reexport         a re-export from @module
;   @heritage.extends / @heritage.implements   a base type of the definition
;   @bind.var + @bind.ctor / @bind.value       a variable typed by a type name or
;                                              by a value extract interprets
;   @bind.field           a field typed by @bind.ctor
;   @bind.clear           a name rebound to a value of unknown type (a
;                         parameter, loop or tuple target); hides outer bindings
;   @import.whole         the import binds the module itself, not a member
;   @bind.fn              the function in `Type::fn(...)` (Rust)
;   @recv.type            a method's receiver type (Go)

; --- definitions ---
(function_definition
  name: (identifier) @name) @def.function

(class_definition
  name: (identifier) @name) @def.class

; module-level names: MAX_RETRIES = 3 / logger = getLogger() — and a lambda
; bound at module level is a function (wins the tie in extract)
(module
  (expression_statement
    (assignment left: (identifier) @name) @def.constant))
(module
  (expression_statement
    (assignment left: (identifier) @name right: (lambda)) @def.function))

; class attributes: `rate: int = 5`, `limit = 10`
(class_definition
  body: (block
    (expression_statement
      (assignment left: (identifier) @name) @def.constant)))

; class with bases → one heritage fact per base (def deduped downstream)
(class_definition
  name: (identifier) @name
  superclasses: (argument_list (identifier) @heritage.extends)) @def.class

; --- type bindings: constructor calls AND annotations both type a name ---
; x = ClassName(...)         — whether the callee is a class is decided at resolve
(assignment
  left: (identifier) @bind.var
  right: (call
    function: (identifier) @bind.ctor))

; self.repo = UserRepo(...)  — field typed by constructor in __init__
(assignment
  left: (attribute) @bind.var
  right: (call
    function: (identifier) @bind.ctor))

; x: Foo = ...  /  x: Foo    — explicit annotation
(assignment
  left: (identifier) @bind.var
  type: (type (identifier) @bind.ctor))

; def f(u: User):            — typed parameter
(typed_parameter
  (identifier) @bind.var
  type: (type (identifier) @bind.ctor))

; def f(u: User = None):
(typed_default_parameter
  name: (identifier) @bind.var
  type: (type (identifier) @bind.ctor))

; (u := make())               — walrus: typed like an assignment
(named_expression
  name: (identifier) @bind.var
  value: (_) @bind.value)

; --- rebinding forms with no readable type: each hides any outer binding ---
(parameters (identifier) @bind.clear)
(lambda_parameters (identifier) @bind.clear)
(default_parameter name: (identifier) @bind.clear)
(list_splat_pattern (identifier) @bind.clear)
(dictionary_splat_pattern (identifier) @bind.clear)
(pattern_list (identifier) @bind.clear)
(tuple_pattern (identifier) @bind.clear)
(list_pattern (identifier) @bind.clear)
(for_statement left: (identifier) @bind.clear)
(for_in_clause left: (identifier) @bind.clear)
(as_pattern_target (identifier) @bind.clear)
(augmented_assignment left: (identifier) @bind.clear)

; --- imports ---
; from a.b import name   → name + module "a.b" (one match per imported name)
(import_from_statement
  module_name: (dotted_name) @module
  name: (dotted_name
    (identifier) @name .)) @ref.import

; from .rel import name  → relative module (".mod", "..", "..pkg")
(import_from_statement
  module_name: (relative_import) @module
  name: (dotted_name
    (identifier) @name .)) @ref.import

; from a import x as y   → binds y, targets x
(import_from_statement
  module_name: (dotted_name) @module
  name: (aliased_import
    name: (dotted_name (identifier) @target .)
    alias: (identifier) @name)) @ref.import

(import_from_statement
  module_name: (relative_import) @module
  name: (aliased_import
    name: (dotted_name (identifier) @target .)
    alias: (identifier) @name)) @ref.import

; import a.b             → binds "b", module "a.b"
(import_statement
  name: (dotted_name
    (identifier) @name .) @module) @ref.import @import.whole

; --- call sites ---
; bare call: import facts may apply
(call
  function: (identifier) @name) @ref.call

; method call (obj.name()): import facts must NOT apply (an import binds the
; bare name, not a property access). The receiver is captured so resolution can
; recognize self/cls and constructor-bound locals.
(call
  function: (attribute
    object: (_) @receiver
    attribute: (identifier) @name)) @ref.method

; --- every plain assignment: extract types the name from the value, or clears
;     an earlier type when the value is untypable ---
(assignment
  left: (identifier) @bind.var
  right: (_) @bind.value)
