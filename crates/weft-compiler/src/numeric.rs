use weft_syntax::{BinOp, Expr};

/// The same arithmetic is used to fold constant M1 style arguments and to execute bindings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Number {
    Int(i64),
    Float(f64),
}

impl Number {
    pub fn as_f64(self) -> f64 {
        match self {
            Self::Int(n) => n as f64,
            Self::Float(n) => n,
        }
    }

    pub fn binary(self, op: BinOp, rhs: Self) -> Result<Self, &'static str> {
        if let (Self::Int(a), Self::Int(b)) = (self, rhs) {
            return Ok(Self::Int(match op {
                BinOp::Add => a.saturating_add(b),
                BinOp::Sub => a.saturating_sub(b),
                BinOp::Mul => a.saturating_mul(b),
                BinOp::Div if b == 0 => return Err("integer division by zero"),
                BinOp::Div => a.saturating_div(b),
            }));
        }
        let (a, b) = (self.as_f64(), rhs.as_f64());
        let result = match op {
            BinOp::Add => a + b,
            BinOp::Sub => a - b,
            BinOp::Mul => a * b,
            BinOp::Div if b == 0.0 => return Err("float division by zero"),
            BinOp::Div => a / b,
        };
        if result.is_finite() {
            Ok(Self::Float(result))
        } else {
            Err("floating-point arithmetic overflow")
        }
    }

    pub(crate) fn constant(expr: &Expr) -> Result<Option<Self>, &'static str> {
        match expr {
            Expr::Int(n) => Ok(Some(Self::Int(*n))),
            Expr::Float(n) => Ok(Some(Self::Float(*n))),
            Expr::Binary { op, lhs, rhs } => {
                let left = Self::constant(lhs)?;
                let right = Self::constant(rhs)?;
                if matches!(op, BinOp::Div)
                    && matches!(rhs.as_ref(), Expr::Int(0) | Expr::Float(0.0))
                {
                    // check_expr already diagnoses a literal zero divisor.
                    return Ok(None);
                }
                match (left, right) {
                    (Some(a), Some(b)) => a.binary(*op, b).map(Some),
                    (None, Some(Self::Int(0) | Self::Float(0.0))) if *op == BinOp::Div => {
                        Err("division by zero")
                    }
                    _ => Ok(None),
                }
            }
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::analyze_source;

    #[test]
    fn known_zero_divisors_in_legacy_arguments_are_diagnosed_once() {
        for numerator in ["4", "n"] {
            for divisor in ["0", "0.0", "(3 - 3)", "(3.0 - 3)"] {
                for modifier in ["", ".width(8)"] {
                    let argument = format!("width: {numerator} / {divisor}");
                    let source = format!(
                        "component C {{ state n = 4 view {{ Column({argument}){modifier} }} }}"
                    );
                    let out = analyze_source(&source);
                    assert_eq!(out.diagnostics.len(), 1, "{source}: {:?}", out.diagnostics);
                    let diagnostic = &out.diagnostics[0];
                    assert!(diagnostic.message.contains("division by zero"), "{source}");
                    assert_eq!(
                        &source[diagnostic.span.start..diagnostic.span.end],
                        argument
                    );
                }
            }
        }
    }

    #[test]
    fn valid_reactive_divisions_keep_only_surviving_bindings() {
        let out = analyze_source(
            "component C { state n = 8 view { Row(width: n / (3 - 1)) Row(width: 8 / n).width(5) } }",
        );
        assert!(out.diagnostics.is_empty(), "{:?}", out.diagnostics);
        let bindings = &out.module.components[0].view_bindings;
        assert_eq!(bindings.len(), 1);
        assert_eq!(bindings[0].node_path, "view[0]");
        assert_eq!(bindings[0].dependencies, ["n"]);
    }
}
