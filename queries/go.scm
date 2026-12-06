; Sharingan tags query — Go
; See python.scm for capture conventions. Go-specific notes:
;   * Methods live OUTSIDE their type (`func (s *Server) Start()`), so the
;     receiver type is captured as @recv.type and extract synthesizes the
;     parent scope: id becomes `file#struct:Server/method:Start`.
;   * Imports bind a package, not a symbol: extract derives the binding name
;     from the path's last segment; `util.Helper()` resolves through it.

; --- definitions ---
(function_declaration
  name: (identifier) @name) @def.function

; method with pointer receiver: func (s *Server) Start()
(method_declaration
  receiver: (parameter_list
    (parameter_declaration
      type: (pointer_type (type_identifier) @recv.type)))
  name: (field_identifier) @name) @def.method

; method with value receiver: func (s Server) Start()
(method_declaration
  receiver: (parameter_list
    (parameter_declaration
      type: (type_identifier) @recv.type))
  name: (field_identifier) @name) @def.method

; generic receivers: func (b *Box[T]) Get() / func (b Box[T]) Peek()
(method_declaration
  receiver: (parameter_list
    (parameter_declaration
      type: (pointer_type (generic_type type: (type_identifier) @recv.type))))
  name: (field_identifier) @name) @def.method

(method_declaration
  receiver: (parameter_list
    (parameter_declaration
      type: (generic_type type: (type_identifier) @recv.type)))
  name: (field_identifier) @name) @def.method

(type_declaration
  (type_spec
    name: (type_identifier) @name
    type: (struct_type))) @def.struct

; any other named type: `type ID int`, `type Handler func(int)` (structs and
; interfaces win the tie in extract)
(type_declaration
  (type_spec
    name: (type_identifier) @name)) @def.type

; package-level constants and vars
(source_file
  (const_declaration
    (const_spec name: (identifier) @name) @def.constant))
(source_file
  (var_declaration
    (var_spec name: (identifier) @name) @def.constant))

(type_declaration
  (type_spec
    name: (type_identifier) @name
    type: (interface_type))) @def.interface

; --- type bindings ---
; any typed parameter (includes method receivers): (s *Server) / (u User)
(parameter_declaration
  name: (identifier) @bind.var
  type: (type_identifier) @bind.ctor)

(parameter_declaration
  name: (identifier) @bind.var
  type: (pointer_type (type_identifier) @bind.ctor))

; var x Type / x := Type{...}
(var_spec
  name: (identifier) @bind.var
  type: (type_identifier) @bind.ctor)

(short_var_declaration
  left: (expression_list (identifier) @bind.var)
  right: (expression_list
    (composite_literal
      type: (type_identifier) @bind.ctor)))

; struct field: Repo *UserRepo → typed as self.Repo
(field_declaration
  name: (field_identifier) @bind.field
  type: (type_identifier) @bind.ctor)

(field_declaration
  name: (field_identifier) @bind.field
  type: (pointer_type (type_identifier) @bind.ctor))

; --- imports ---
; import "repo/pkg/util" — no symbol binding; extract derives the package
; name from the last path segment
(import_spec
  path: (interpreted_string_literal) @module) @ref.import

; --- call sites ---
(call_expression
  function: (identifier) @name) @ref.call

; pkg.Func() or receiver.Method()
(call_expression
  function: (selector_expression
    operand: (_) @receiver
    field: (field_identifier) @name)) @ref.method

; --- x := value: derive a type from the value, or clear an earlier one ---
(short_var_declaration
  left: (expression_list (identifier) @bind.var)
  right: (expression_list (_) @bind.value))
