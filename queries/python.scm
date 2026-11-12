; Sharingan tags query — Python
; Capture conventions:
;   @name       identifier of the definition or callee
;   @def.<kind> a definition node (kind → SymbolKind::from_capture)
;   @ref.call   a call site

; --- definitions ---
(function_definition
  name: (identifier) @name) @def.function

(class_definition
  name: (identifier) @name) @def.class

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
    (identifier) @name .) @module) @ref.import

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
