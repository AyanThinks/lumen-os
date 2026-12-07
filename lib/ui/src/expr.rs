//! Calculator expressions: + - * / % ( ) and unary minus, f64, recursive descent.

use alloc::string::String;

struct P<'a> {
    s: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.s.get(self.i) == Some(&b' ') {
            self.i += 1;
        }
    }
    fn peek(&mut self) -> Option<u8> {
        self.ws();
        self.s.get(self.i).copied()
    }
    fn expr(&mut self) -> Result<f64, &'static str> {
        let mut v = self.term()?;
        while let Some(c @ (b'+' | b'-')) = self.peek() {
            self.i += 1;
            let r = self.term()?;
            v = if c == b'+' { v + r } else { v - r };
        }
        Ok(v)
    }
    fn term(&mut self) -> Result<f64, &'static str> {
        let mut v = self.unary()?;
        while let Some(c @ (b'*' | b'/' | b'%' | b'x')) = self.peek() {
            self.i += 1;
            let r = self.unary()?;
            v = match c {
                b'/' if r == 0.0 => return Err("Cannot divide by zero"),
                b'/' => v / r,
                b'%' if r == 0.0 => return Err("Cannot divide by zero"),
                b'%' => v % r,
                _ => v * r,
            };
        }
        Ok(v)
    }
    fn unary(&mut self) -> Result<f64, &'static str> {
        match self.peek() {
            Some(b'-') => {
                self.i += 1;
                Ok(-self.unary()?)
            }
            Some(b'+') => {
                self.i += 1;
                self.unary()
            }
            _ => self.atom(),
        }
    }
    fn atom(&mut self) -> Result<f64, &'static str> {
        match self.peek() {
            Some(b'(') => {
                self.i += 1;
                let v = self.expr()?;
                if self.peek() != Some(b')') {
                    return Err("Missing )");
                }
                self.i += 1;
                Ok(v)
            }
            Some(c) if c.is_ascii_digit() || c == b'.' => {
                let start = self.i;
                while self.s.get(self.i).is_some_and(|c| c.is_ascii_digit() || *c == b'.') {
                    self.i += 1;
                }
                let t = core::str::from_utf8(&self.s[start..self.i]).map_err(|_| "Bad number")?;
                t.parse::<f64>().map_err(|_| "Bad number")
            }
            _ => Err("Incomplete expression"),
        }
    }
}

pub fn eval(s: &str) -> Result<f64, &'static str> {
    let mut p = P { s: s.as_bytes(), i: 0 };
    let v = p.expr()?;
    if p.peek().is_some() {
        return Err("Unexpected input");
    }
    if !v.is_finite() {
        return Err("Overflow");
    }
    Ok(v)
}

/// Format without trailing zeros (up to 10 significant decimals).
pub fn format(v: f64) -> String {
    if v == (v as i64) as f64 && v.abs() < 1e15 {
        return alloc::format!("{}", v as i64);
    }
    let mut s = alloc::format!("{v:.10}");
    while s.ends_with('0') {
        s.pop();
    }
    if s.ends_with('.') {
        s.pop();
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn arithmetic() {
        assert_eq!(format(eval("2+3").unwrap()), "5");
        assert_eq!(format(eval("2+3*4").unwrap()), "14");
        assert_eq!(format(eval("(2+3)*4").unwrap()), "20");
        assert_eq!(format(eval("-7/2").unwrap()), "-3.5");
        assert_eq!(format(eval("1/3").unwrap()), "0.3333333333");
        assert_eq!(eval("1/0"), Err("Cannot divide by zero"));
        assert_eq!(eval("2+"), Err("Incomplete expression"));
        assert_eq!(eval("(1"), Err("Missing )"));
    }
}
