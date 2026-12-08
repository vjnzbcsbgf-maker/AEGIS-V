# AegisLang v1

Lenguaje propio, pequeño y compilable en una pasada a bytecode AEGIS
(`lang::compile(src) -> Result<Vec<Word>, String>`, ver `SPEC.md`).
Sin funciones, strings, arrays ni punteros: solo enteros de 64 bits,
variables en registros y control de flujo estructurado. Todo programa
válido termina en `halt` (ver §5).

Los ejemplos de `examples/` usan únicamente el subconjunto garantizado
por `SPEC.md`: `let`, asignación, `while`, `if`/`else`, `print`, `putc`,
`return` y expresiones con `+ - * / < == !=`.

## 1. Gramática (EBNF)

```ebnf
program     = { statement } EOF ;

statement   = let_stmt
            | assign_stmt
            | while_stmt
            | if_stmt
            | print_stmt
            | putc_stmt
            | return_stmt ;

let_stmt    = "let" IDENT "=" expr ";" ;
assign_stmt = IDENT "=" expr ";" ;
while_stmt  = "while" expr block ;
if_stmt     = "if" expr block [ "else" block ] ;
block       = "{" { statement } "}" ;
print_stmt  = "print" "(" expr ")" ";" ;
putc_stmt   = "putc" "(" expr ")" ";" ;
return_stmt = "return" expr ";" ;

expr        = comparison ;
comparison  = additive [ ("<" | "==" | "!=") additive ] ;
additive    = multiplicative { ("+" | "-") multiplicative } ;
multiplicative = unary { ("*" | "/") unary } ;
unary       = "-" unary | primary ;
primary     = INT | IDENT | "(" expr ")" ;

IDENT       = (ALPHA | "_") { ALPHA | DIGIT | "_" } ;
INT         = DIGIT { DIGIT } ;
```

Notas léxicas:

- Palabras reservadas: `let while if else print putc return`. No pueden
  usarse como identificadores. Todo lo demás es sensible a mayúsculas.
- `INT` es decimal sin signo, rango `0..=9223372036854775807` (i64::MAX).
  Los negativos se escriben con menos unario: `-42`. Sin hex, sin
  sufijos, sin separadores `_`.
- Comentario de línea: `//` hasta el fin de línea. No hay comentario
  de bloque en v1.
- El espacio en blanco (incluidos saltos de línea) es insignificante
  salvo como separador de tokens.
- `;` es obligatorio tras `let`, asignación, `print`, `putc` y `return`,
  y no se usa tras un bloque `}`.
- La condición de `while`/`if` no lleva paréntesis obligatorios:
  `while i < 10 { ... }`. Los paréntesis de agrupación siguen siendo
  válidos: `while (i < 10) { ... }`.
- No hay `else if`: se escribe `else { if ... { } }`.

## 2. Precedencia y asociatividad

De menor a mayor precedencia:

| Nivel | Operadores     | Asociatividad |
|-------|----------------|---------------|
| 1     | `<` `==` `!=`  | no asociativo |
| 2     | `+` `-`        | izquierda     |
| 3     | `*` `/`        | izquierda     |
| 4     | `-` unario     | derecha       |
| 5     | literal, variable, `( expr )` | — |

La comparación no es asociativa: `a < b < c` es error de compilación,
no `(a < b) < c`. Así se evita el clásico resultado silencioso `0/1 < c`.

## 3. Valores y expresiones

- Todo valor es un entero de 64 bits en complemento a dos (i64).
- `+`, `-`, `*` y el menos unario envuelven módulo 2^64 (semántica
  *wrapping*, igual que los opcodes `Add`/`Sub`/`Mul`): no hay fault
  por overflow. `-(-9223372036854775807 - 1)` envuelve a sí mismo.
- `/` compila al opcode `DivU`: es división **sin signo** del patrón
  de bits, con truncamiento. Para operandos no negativos coincide con
  la división i64 habitual; con operandos negativos el resultado es el
  cociente unsigned, no el firmado. Regla práctica v1: dividir solo
  valores `>= 0`. Dividir por cero es fault de la VM (`DivU`).
- `<` compila a `Slt`, que en la ISA compara **unsigned**. Igual que
  `/`: con operandos no negativos coincide con `<` firmado; con
  negativos compara el patrón de bits como u64. `==` y `!=` comparan
  el patrón de bits y son exactos para cualquier i64.
- Las comparaciones producen `1` (verdadero) o `0` (falso), y pueden
  usarse como enteros: `let ok = x < 10;`.
- No hay `%` en v1 (la ISA no tiene opcode): es error de compilación.
  El resto se expresa a mano con valores no negativos:
  `let r = a - (a / b) * b;`.
- No hay operadores lógicos ni de bits (`&&`, `||`, `!`, `&`, `|`, `^`,
  `<<`, `>>`) ni `<=`/`>=`. Equivalencias:
  - `a <= b` → `a < b + 1` (si `b` no es i64::MAX). En la práctica,
    reescribir el bucle: `while i < 101` en vez de `while i <= 100`.
  - `a >= b` → `b < a + 1`; `a > b` → `b < a`.
  - AND: `if` anidados. NOT: `expr == 0`.
- Evaluación de izquierda a derecha; sin efectos laterales dentro de
  una expresión (no hay llamadas ni asignaciones como expresión), el
  orden solo importa para el fault de división por cero.

## 4. Variables

- `let x = expr;` declara `x` y le asigna el valor inicial. El
  inicializador es obligatorio (no hay `let x;`).
- Ámbito plano único para todo el programa: no hay ámbito de bloque ni
  shadowing. Una variable declarada dentro de un `while`/`if` sigue
  visible tras el bloque, y su inicializador se ejecuta cada vez que
  el flujo pasa por el `let` (p. ej. en cada iteración).
- Declarar dos veces el mismo nombre es error de compilación.
- Usar o asignar una variable no declarada (o declarada más abajo en
  el fuente) es error de compilación: la declaración debe preceder
  textualmente a todo uso.
- `x = expr;` asigna a una variable ya declarada.
- Las variables viven en registros (SPEC). v1 garantiza al menos 16
  variables simultáneas; superar el límite del compilador es error de
  compilación, nunca reutilización silenciosa de un registro vivo.

## 5. Sentencias y terminación

- `while expr { ... }`: evalúa la condición antes de cada iteración;
  cualquier valor distinto de cero es verdadero. Cero iteraciones si
  la condición inicial es `0`.
- `if expr { ... } else { ... }`: el `else` es opcional; condición
  distinta de cero ejecuta el primer bloque.
- `print(expr);`: imprime el valor como decimal **con signo** seguido
  de `\n`, vía la rutina emitida por el compilador sobre `ecall 1`
  (putc). `print(0);` imprime `0\n`; `print(-7);` imprime `-7\n`.
- `putc(expr);`: emite un byte, los 8 bits bajos del valor, vía
  `ecall 1` con el byte en `r11`. Sin salto de línea. No hay strings
  ni literales de carácter en v1: el texto se emite por códigos,
  `putc(72);` es `H` (ver `examples/hello.lang`).
- `return expr;`: termina el programa con `expr` como código de
  salida (`ecall 3`, código en `r11`), seguido de `halt` inalcanzable
  para que el bytecode verificado siempre acabe en `halt`. Un
  `return` dentro de un bucle o `if` sale del programa entero.
- Llegar al final del programa sin `return` equivale a `return 0;`.
- Un programa vacío es válido y equivale a `return 0;`.

## 6. Errores de compilación

`compile` devuelve `Err(String)` (nunca bytecode parcial) ante:

- token o carácter inesperado, `;`/`}`/`)` ausente, bloque sin cerrar;
- palabra reservada usada como identificador;
- literal fuera de rango (`> 9223372036854775807`);
- redeclaración, uso o asignación de variable no declarada;
- comparación encadenada (`a < b < c`);
- `%` y cualquier operador no listado en la gramática;
- más variables que registros disponibles para el compilador.

El mensaje debe identificar el problema (nombre o token) para que el
error sea accionable; el formato exacto no es parte del lenguaje.

## 7. Notas de codegen (para `lang.rs`, no normativas del lenguaje)

- Reservar `r0` (cero), `r10`–`r12` (syscalls: retorno, arg1, arg2) y
  registros scratch para temporales y para la rutina de `print`; las
  variables de usuario van en los registros restantes y la rutina de
  `print` no debe pisarlas (guardar/restaurar o usar solo scratch).
- Literales: `addi` cubre `-256..=255` (imm9 con signo); constantes
  mayores se construyen con `addi`/`sll`/`or` por trozos.
- Saltos: `jmp`/`jz`/`jnz`/`jal` tienen imm9 relativo a `pc+1`
  (`-256..=255` instrucciones). Bloques largos y la llamada a la
  rutina de `print` necesitan trampolines o saltos encadenados; el
  lenguaje no impone límite de tamaño de bloque.
- `==`: `sub` + `jz`/`jnz` o materializar 0/1; `!=` simétrico;
  `<`: `slt`. Condiciones: `jz` sobre el valor de la expresión.
- Todo el bytecode emitido debe pasar `verifier::verify` y la última
  instrucción debe ser `halt`.

## 8. Ejemplos

| Archivo              | Qué hace                                  | Salida   |
|----------------------|-------------------------------------------|----------|
| `examples/hello.lang` | `putc` por códigos ASCII                 | `Hello\n` |
| `examples/sum.lang`   | suma 1..100 con `while`, `print`, `return` | `5050\n` |
| `examples/fib.lang`   | Fibonacci iterativo, fib(10)              | `55\n`   |

```text
let total = 0;
let i = 1;
while i < 101 {
    total = total + i;
    i = i + 1;
}
print(total);
return total;
```

## 9. Fuera de v1 (reservado, no usar)

Funciones y llamadas, strings y literales de carácter, arrays,
punteros, `%`, operadores lógicos/de bits, `<=`/`>=`, `else if`,
`for`, ámbito de bloque, entrada (`getc`) y literales hexadecimales.
Añadir cualquiera exige actualizar esta gramática y `lang.rs` a la vez.
