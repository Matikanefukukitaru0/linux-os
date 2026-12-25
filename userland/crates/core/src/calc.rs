//! Arithmetic as people type it: 12% of 80, 3 x 4, (1+2)/3.

struct P<'a> {
    s: &'a [char],
    i: usize,
    depth: u32,
}

/// The value of an expression, or `None` if it is not one.
pub fn eval(text: &str) -> Option<f64> {
    let t: String = text
        .to_lowercase()
        .replace("% of", "/100*")
        .replace("sqrt", "√")
        .replace("pi", "π")
        .replace(['×', 'x'], "*")
        .replace('÷', "/")
        .replace('−', "-")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    let s: Vec<char> = t.chars().collect();
    if s.is_empty() {
        return None;
    }
    let mut p = P { s: &s, i: 0, depth: 0 };
    let v = p.sum()?;
    (p.i == s.len() && v.is_finite()).then_some(v)
}

impl P<'_> {
    fn peek(&self) -> Option<char> {
        self.s.get(self.i).copied()
    }
    fn take(&mut self, c: char) -> bool {
        let hit = self.peek() == Some(c);
        self.i += hit as usize;
        hit
    }
    fn sum(&mut self) -> Option<f64> {
        self.depth += 1;
        if self.depth > 100 {
            return None;
        }
        let mut v = self.product()?.0;
        loop {
            let sign = if self.take('+') {
                1.0
            } else if self.take('-') {
                -1.0
            } else {
                break;
            };
            // 200 + 10% means ten per cent of the 200
            let (n, percent) = self.product()?;
            v += sign * if percent { v * n } else { n };
        }
        self.depth -= 1;
        Some(v)
    }
    fn product(&mut self) -> Option<(f64, bool)> {
        let (mut v, mut percent) = self.power()?;
        loop {
            if self.take('*') {
                v *= self.power()?.0;
            } else if self.take('/') {
                v /= self.power()?.0;
            } else if matches!(self.peek(), Some('(' | '√' | 'π')) {
                v *= self.power()?.0; // 2(3+4)
            } else {
                return Some((v, percent));
            }
            percent = false;
        }
    }
    fn power(&mut self) -> Option<(f64, bool)> {
        self.depth += 1;
        if self.depth > 100 {
            return None;
        }
        let v = self.signed()?;
        self.depth -= 1;
        Some(v)
    }
    fn signed(&mut self) -> Option<(f64, bool)> {
        if self.take('-') {
            let v = self.power()?;
            return Some((-v.0, v.1));
        }
        let mut v = self.atom()?;
        if self.take('^') {
            v = v.powf(self.power()?.0);
        }
        if self.take('%') {
            return Some((v / 100.0, true));
        }
        Some((v, false))
    }
    fn atom(&mut self) -> Option<f64> {
        if self.take('(') {
            let v = self.sum()?;
            // a missing bracket at the very end is forgiven
            return (self.take(')') || self.i == self.s.len()).then_some(v);
        }
        if self.take('√') {
            self.depth += 1;
            if self.depth > 100 {
                return None;
            }
            let v = self.atom()?.sqrt();
            self.depth -= 1;
            return Some(v);
        }
        if self.take('π') {
            return Some(std::f64::consts::PI);
        }
        let from = self.i;
        while self.peek().is_some_and(|c| c.is_ascii_digit() || c == '.' || c == ',') {
            self.i += 1;
        }
        self.s[from..self.i].iter().map(|c| if *c == ',' { '.' } else { *c }).collect::<String>().parse().ok()
    }
}

/// A result without the noise of binary fractions: 0.3, not 0.30000000000000004.
pub fn show(v: f64) -> String {
    if v == 0.0 {
        return "0".into();
    }
    if v.abs() >= 1e15 || v.abs() < 1e-6 {
        return format!("{v:.8e}").replace('e', " × 10^");
    }
    let digits = (12 - v.abs().log10().floor() as i32).clamp(0, 12) as usize;
    let s = format!("{v:.digits$}");
    if s.contains('.') {
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    } else {
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sums() {
        for (e, v) in [
            ("2+2", "4"), ("0.1 + 0.2", "0.3"), ("3 x 4", "12"), ("(1+2)/4", "0.75"), ("2^10", "1024"), ("-3^2", "-9"),
            ("12% of 80", "9.6"), ("200+10%", "220"), ("200-10%", "180"), ("2(3+4)", "14"), ("sqrt 16", "4"), ("2*(3+1", "8"),
            ("10/3", "3.333333333333"), ("1,5*2", "3"),
        ] {
            assert_eq!(eval(e).map(show).as_deref(), Some(v), "{e}");
        }
    }

    #[test]
    fn not_sums() {
        for e in ["", "hello", "2+", "1/0", "((", ")", &"(".repeat(5000), &"-".repeat(5000), &"2^".repeat(50000), &"√".repeat(50000)] {
            assert_eq!(eval(e), None, "{}", e.chars().take(20).collect::<String>());
        }
    }
}
