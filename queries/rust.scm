; Sharingan tags query — Rust
; See python.scm for capture conventions.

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

(static_item
  name: (identifier) @name) @def.constant

(type_item
  name: (type_identifier) @name) @def.type

(union_item
  name: (type_identifier) @name) @def.union

(macro_definition
  name: (identifier) @name) @def.function

; trait methods declared without a body: `fn area(&self) -> f64;`
(function_signature_item
  name: (identifier) @name) @def.function

; impl blocks are containers named after their type: methods nest under
; `impl:Foo`; method lookup is by name, so struct:Foo and impl:Foo act as one type
(impl_item
  type: (type_identifier) @name) @def.impl

; generic impls: `impl<T> Wrapper<T> { ... }` — named after the base type
(impl_item
  type: (generic_type type: (type_identifier) @name)) @def.impl

(impl_item
  trait: (_)
  type: (generic_type type: (type_identifier) @name)) @def.impl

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

; rebinding forms with no readable type: each hides any outer binding
; (a typed parameter's binding above wins at the same site)
(parameter pattern: (identifier) @bind.clear)
(closure_parameters (identifier) @bind.clear)
(for_expression pattern: (identifier) @bind.clear)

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

; Type::f() / Self::f(): a call on a type; extract keeps this form over the
; bare one above
(call_expression
  function: (scoped_identifier
    path: (identifier) @receiver
    name: (identifier) @name)) @ref.method

; method call (x.f()): import facts must not apply; receiver captured
(call_expression
  function: (field_expression
    value: (_) @receiver
    field: (field_identifier) @name)) @ref.method

; --- every let: derive a type from the value (`Foo::open()?`, a fn's
;     return type), or clear an earlier one ---
(let_declaration
  pattern: (identifier) @bind.var
  value: (_) @bind.value)
