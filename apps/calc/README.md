# Calculator (`calc`)

**Status:** implemented

Keyboard calculator. Supports `+ - * / %`, parentheses, unary minus and decimals (f64, evaluated by `lumen_ui::expr`, which has unit tests). Enter or `=` evaluates, Esc or `c` clears, and Backspace deletes. The keypad is drawn but is not clickable: Prism does not forward pointer events to clients yet.
