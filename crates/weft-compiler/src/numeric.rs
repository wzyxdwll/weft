use weft_syntax::{BinOp, Expr, ExprKind, Span, UnaryOp};

/// The same arithmetic is used to fold constant M1 style arguments and to execute bindings.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Number {
    Int(i64),
    Float(f64),
}

enum ConstEval {
    Const(Number),
    Dynamic,
    HasError,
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

    /// Prefix `-`. Integer negation saturates like the other integer operators and float
    /// negation flips the sign, so it can neither fail nor produce a non-finite value.
    pub fn negate(self) -> Self {
        match self {
            Self::Int(n) => Self::Int(n.saturating_neg()),
            Self::Float(n) => Self::Float(-n),
        }
    }

    pub(crate) fn constant(expr: &Expr) -> Result<Option<Self>, (&'static str, Span)> {
        match Self::constant_eval(expr)? {
            ConstEval::Const(n) => Ok(Some(n)),
            ConstEval::Dynamic | ConstEval::HasError => Ok(None),
        }
    }

    /// Fold every leaf value of a conditional dimension argument in source order, descending
    /// iteratively through nested conditionals without ever folding conditions.
    pub(crate) fn fold_conditional_values(
        expr: &Expr,
        mut visit: impl FnMut(Span, Result<Option<Self>, (&'static str, Span)>),
    ) {
        let mut stack = vec![expr];
        while let Some(current) = stack.pop() {
            if let ExprKind::If(cond_expr) = &current.kind {
                stack.push(&cond_expr.else_value);
                for branch in cond_expr.branches.iter().rev() {
                    stack.push(&branch.value);
                }
            } else {
                visit(current.span, Self::constant(current));
            }
        }
    }

    fn constant_eval(expr: &Expr) -> Result<ConstEval, (&'static str, Span)> {
        match &expr.kind {
            ExprKind::Int(n) => Ok(ConstEval::Const(Self::Int(*n))),
            ExprKind::Float(n) => Ok(ConstEval::Const(Self::Float(*n))),
            ExprKind::Error => Ok(ConstEval::HasError),
            ExprKind::Binary { op, lhs, rhs } => {
                let left = Self::constant_eval(lhs)?;
                let right = Self::constant_eval(rhs)?;
                if matches!(left, ConstEval::HasError) || matches!(right, ConstEval::HasError) {
                    return Ok(ConstEval::HasError);
                }
                if matches!(op, BinOp::Div) && is_literal_zero(rhs) {
                    // check_expr already diagnoses a literal zero divisor.
                    return Ok(ConstEval::Dynamic);
                }
                match (left, right) {
                    (ConstEval::Const(a), ConstEval::Const(b)) => a
                        .binary(*op, b)
                        .map(ConstEval::Const)
                        .map_err(|msg| (msg, expr.span)),
                    (ConstEval::Dynamic, ConstEval::Const(Self::Int(0) | Self::Float(0.0)))
                        if *op == BinOp::Div =>
                    {
                        Err(("division by zero", expr.span))
                    }
                    _ => Ok(ConstEval::Dynamic),
                }
            }
            ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => Ok(match Self::constant_eval(operand)? {
                ConstEval::Const(n) => ConstEval::Const(n.negate()),
                other => other,
            }),
            _ => Ok(ConstEval::Dynamic),
        }
    }
}

/// A literal `0` or `0.0` divisor, optionally under prefix `-`, such as `0`, `-0` or `-(0.0)`.
/// Shared by `check_expr` and the constant folding above so that such a divisor is diagnosed
/// exactly once, by `check_expr`.
pub(crate) fn is_literal_zero(expr: &Expr) -> bool {
    let mut current = expr;
    while let ExprKind::Unary {
        op: UnaryOp::Neg,
        operand,
    } = &current.kind
    {
        current = operand;
    }
    matches!(current.kind, ExprKind::Int(0) | ExprKind::Float(0.0))
}

#[cfg(test)]
mod tests {
    use crate::analyze_source;

    #[test]
    fn known_zero_divisors_in_legacy_arguments_are_diagnosed_once() {
        for numerator in ["4", "n"] {
            for divisor in [
                "0",
                "0.0",
                "(3 - 3)",
                "(3.0 - 3)",
                "-0",
                "-0.0",
                "-(0.0)",
                "- -0",
                "-(3 - 3)",
                "-(3.0 - 3)",
            ] {
                for modifier in ["", ".width(8)"] {
                    let expr_text = format!("{numerator} / {divisor}");
                    let argument = format!("width: {expr_text}");
                    let source = format!(
                        "component C {{ state n = 4 view {{ Column({argument}){modifier} }} }}"
                    );
                    let out = analyze_source(&source);
                    assert_eq!(out.diagnostics.len(), 1, "{source}: {:?}", out.diagnostics);
                    let diagnostic = &out.diagnostics[0];
                    assert!(diagnostic.message.contains("division by zero"), "{source}");
                    assert_eq!(
                        &source[diagnostic.span.start..diagnostic.span.end],
                        expr_text
                    );
                }
            }
        }
    }

    #[test]
    fn prefix_minus_folds_dimension_arguments() {
        for (argument, valid) in [
            ("width: -4", false),
            ("height: -0.5", false),
            ("padding: -(2 - 4 - 1)", true),
            ("gap: -(2 - 4)", true),
            ("gap: -(-4)", true),
            ("size: - -12", true),
            ("width: -(2 - 4) - 5", false),
            ("gap: -n", true),
        ] {
            let element = if argument.starts_with("size") {
                format!("Text(\"x\", {argument})")
            } else {
                format!("Column({argument}) {{ Row }}")
            };
            let source = format!("component C {{ state n = 2 view {{ {element} }} }}");
            let out = analyze_source(&source);
            if valid {
                assert!(
                    out.diagnostics.is_empty(),
                    "{argument}: {:?}",
                    out.diagnostics
                );
            } else {
                assert_eq!(
                    out.diagnostics.len(),
                    1,
                    "{argument}: {:?}",
                    out.diagnostics
                );
                assert_eq!(out.diagnostics[0].code, "style.value", "{argument}");
                let span = out.diagnostics[0].span;
                assert_eq!(&source[span.start..span.end], argument, "{argument}");
            }
        }
    }

    #[test]
    fn negation_saturates_integers_and_flips_float_sign() {
        use crate::Number;
        assert_eq!(Number::Int(5).negate(), Number::Int(-5));
        assert_eq!(Number::Int(i64::MIN).negate(), Number::Int(i64::MAX));
        assert_eq!(Number::Int(i64::MAX).negate(), Number::Int(i64::MIN + 1));
        assert_eq!(Number::Float(2.5).negate(), Number::Float(-2.5));
        let Number::Float(zero) = Number::Float(0.0).negate() else {
            panic!("float stays float");
        };
        assert!(zero == 0.0 && zero.is_sign_negative());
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
