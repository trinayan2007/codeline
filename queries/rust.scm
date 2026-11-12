; Sharingan tags query — Rust
; See python.scm for capture conventions.
; NOTE: methods inside `impl`/`trait` blocks are captured as functions but are
; not yet nested under their type (impl blocks aren't captured as containers).
; That association is the "partial support" area an LSP pass will fill in.

; --- definitions ---
(function_item
  name: (identifier) @name) @def.function

(struct_item
  name: (type_identifier) @name) @def.struct

(enum_item
  name: (type_identifier) @name) @def.enum

(trait_item
  name: (type_identifier) @name) @def.trait

(mod_item
  name: (identifier) @name) @def.module

(const_item
  name: (identifier) @name) @def.constant

; impl blocks are containers named after their type: methods nest under
; `impl:Foo`, and method lookup is name-based so struct:Foo + impl:Foo unify
(impl_item
  type: (type_identifier) @name) @def.impl

; impl Trait for Type → Type IMPLEMENTS Trait (subject resolved by name)
(impl_item
  trait: (type_identifier) @heritage.implements
  type: (type_identifier) @name)

; --- type bindings: constructors AND annotations both type a name ---
; let x = Type::new(...)
(let_declaration
  pattern: (identifier) @bind.var
  value: (call_expression
    function: (scoped_identifier
      path: (identifier) @bind.ctor
      name: (identifier) @bind.fn)))

; let x = Type { ... }
(let_declaration
  pattern: (identifier) @bind.var
  value: (struct_expression
    name: (type_identifier) @bind.ctor))

; let x: Type = ...
(let_declaration
  pattern: (identifier) @bind.var
  type: (type_identifier) @bind.ctor)

; fn f(x: Type) / fn f(x: &Type)
(parameter
  pattern: (identifier) @bind.var
  type: (type_identifier) @bind.ctor)

(parameter
  pattern: (identifier) @bind.var
  type: (reference_type
    type: (type_identifier) @bind.ctor))

; struct field:  repo: UserRepo  → typed as self.repo
(field_declaration
  name: (field_identifier) @bind.field
  type: (type_identifier) @bind.ctor)

; --- imports ---
; use crate::a::Name;
(use_declaration
  argument: (scoped_identifier
    path: (_) @module
    name: (identifier) @name)) @ref.import

; use crate::a::{Name, Other};
(use_declaration
  argument: (scoped_use_list
    path: (_) @module
    list: (use_list (identifier) @name))) @ref.import

; --- call sites ---
(call_expression
  function: (identifier) @name) @ref.call

(call_expression
  function: (scoped_identifier
    name: (identifier) @name)) @ref.call

; method call (x.f()): import facts must not apply; receiver captured
(call_expression
  function: (field_expression
    value: (_) @receiver
    field: (field_identifier) @name)) @ref.method
