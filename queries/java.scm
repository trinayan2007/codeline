; Sharingan tags query — Java
; See python.scm for capture conventions. Java-specific notes:
;   * `speak()` with no receiver is an implicit-this call → @ref.selfmethod
;     (extract sets receiver = "this"), resolved through the enclosing class.
;   * Fields are used bare (`repo.find()`, not `this.repo.find()`), so field
;     bindings are emitted under both `this.repo` and `repo`.

; --- definitions ---
(class_declaration
  name: (identifier) @name) @def.class

(interface_declaration
  name: (identifier) @name) @def.interface

(enum_declaration
  name: (identifier) @name) @def.enum

(record_declaration
  name: (identifier) @name) @def.class

(annotation_type_declaration
  name: (identifier) @name) @def.interface

(method_declaration
  name: (identifier) @name) @def.method

(constructor_declaration
  name: (identifier) @name) @def.method

; --- heritage ---
(class_declaration
  name: (identifier) @name
  superclass: (superclass (type_identifier) @heritage.extends)) @def.class

(class_declaration
  name: (identifier) @name
  interfaces: (super_interfaces
    (type_list (type_identifier) @heritage.implements))) @def.class

; --- type bindings ---
; UserRepo repo = new UserRepo();  /  UserRepo repo;
(local_variable_declaration
  type: (type_identifier) @bind.ctor
  declarator: (variable_declarator
    name: (identifier) @bind.var))

; method parameter: void f(UserRepo repo)
(formal_parameter
  type: (type_identifier) @bind.ctor
  name: (identifier) @bind.var)

; class field: UserRepo repo;
(field_declaration
  type: (type_identifier) @bind.ctor
  declarator: (variable_declarator
    name: (identifier) @bind.field))

; --- imports ---
; import com.app.util.Helper;
(import_declaration
  (scoped_identifier
    scope: (_) @module
    name: (identifier) @name)) @ref.import

; --- call sites ---
; obj.method() — explicit receiver
(method_invocation
  object: (_) @receiver
  name: (identifier) @name) @ref.method

; method() — implicit this
(method_invocation
  !object
  name: (identifier) @name) @ref.selfmethod
