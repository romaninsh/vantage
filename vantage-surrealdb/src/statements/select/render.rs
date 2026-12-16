use crate::surrealdb::rollup::SET_TOTAL;
use crate::{AnySurrealType, Expr, surreal_expr};
use vantage_expressions::result::QueryResult;
use vantage_expressions::{Expression, Expressive, ExpressiveEnum};

use super::SurrealSelect;
use super::select_field::SelectField;
use super::select_target::SelectTarget;

/// How the template of every rendered select starts: an expression whose
/// template does is a sub-select.
pub(crate) const SELECT_PREFIX: &str = "SELECT ";

impl<T: QueryResult> SurrealSelect<T> {
    /// Renders the SELECT fields clause
    fn render_fields(&self) -> Expr {
        if self.fields.is_empty() {
            surreal_expr!("*")
        } else {
            let field_expressions: Vec<Expr> = self
                .fields
                .iter()
                .map(|field| field.clone().into())
                .collect();
            Expression::from_vec(field_expressions, ", ")
        }
    }

    /// Renders the FROM clause
    fn render_from(&self) -> Expr {
        if self.from.is_empty() {
            surreal_expr!("")
        } else {
            let from_expressions: Vec<Expr> = self
                .from
                .iter()
                .map(|target: &SelectTarget| target.clone().into())
                .collect();
            surreal_expr!(
                format!(" FROM {}{{}}", if self.from_only { "ONLY " } else { "" }),
                (Expression::from_vec(from_expressions, ", "))
            )
        }
    }

    /// Renders the WHERE clause
    fn render_where(&self) -> Expr {
        if self.where_conditions.is_empty() {
            surreal_expr!("")
        } else {
            let combined = and_all(self.where_conditions.clone());
            surreal_expr!(" WHERE {}", (combined))
        }
    }

    /// Renders the SPLIT clause (after WHERE, before GROUP).
    fn render_split(&self) -> Expr {
        if self.split.is_empty() {
            surreal_expr!("")
        } else {
            let split_expressions: Vec<Expr> = self.split.to_vec();
            surreal_expr!(" SPLIT {}", (Expression::from_vec(split_expressions, ", ")))
        }
    }

    /// Renders the GROUP clause. `GROUP ALL` is mutually exclusive with
    /// `GROUP BY` and takes precedence when set.
    fn render_group(&self) -> Expr {
        if self.group_all {
            surreal_expr!(" GROUP ALL")
        } else if self.group_by.is_empty() {
            surreal_expr!("")
        } else {
            let group_expressions: Vec<Expr> = self.group_by.to_vec();
            surreal_expr!(
                " GROUP BY {}",
                (Expression::from_vec(group_expressions, ", "))
            )
        }
    }

    /// Renders the ORDER BY clause
    fn render_order_by(&self) -> Expr {
        if self.order_by.is_empty() {
            surreal_expr!("")
        } else {
            let order_expressions: Vec<Expr> = self
                .order_by
                .iter()
                .map(|(expression, ascending)| {
                    if *ascending {
                        surreal_expr!("{}", (expression.clone()))
                    } else {
                        surreal_expr!("{} DESC", (expression.clone()))
                    }
                })
                .collect();
            let combined = Expression::from_vec(order_expressions, ", ");
            surreal_expr!(" ORDER BY {}", (combined))
        }
    }

    /// Renders the LIMIT and START clauses
    fn render_limit(&self) -> Expr {
        match (self.limit, self.skip) {
            (Some(limit), Some(skip)) => surreal_expr!(" LIMIT {} START {}", limit, skip),
            (Some(limit), None) => surreal_expr!(" LIMIT {}", limit),
            (None, Some(skip)) => surreal_expr!(" START {}", skip),
            (None, None) => surreal_expr!(""),
        }
    }

    /// Renders entire statement into an expression
    pub(crate) fn render(&self) -> Expr {
        surreal_expr!(
            format!("{SELECT_PREFIX}{}", "{}".repeat(8)),
            (if self.single_value {
                surreal_expr!("VALUE ")
            } else {
                surreal_expr!("")
            }),
            (self.render_fields()),
            (self.render_from()),
            (self.render_where()),
            (self.render_split()),
            (self.render_group()),
            (self.render_order_by()),
            (self.render_limit())
        )
    }

    /// The statement as text, values inlined. For debugging only: never
    /// embed it in another query.
    pub fn preview(&self) -> String {
        self.render().preview()
    }

    /// The list read: this select with each total in its fields (a
    /// [`SET_TOTAL`] block, `table.sum(c)` and the like) moved into a `LET`
    /// before it, so the database calculates it once rather than once per
    /// row. Totals with the same text share one. Without any, [`Self::render`].
    pub(crate) fn list_expr(&self) -> Expr {
        let mut totals = Vec::new();
        let fields: Vec<SelectField> = self
            .fields
            .iter()
            .map(|field| SelectField::new(hoist_totals(field.clone().into(), &mut totals)))
            .collect();
        if totals.is_empty() {
            return self.render();
        }
        let mut select = self.clone();
        select.fields = fields;
        let lets = totals
            .into_iter()
            .enumerate()
            .map(|(n, (_, total))| surreal_expr!(format!("LET $set_{n} = {{}}; "), (total)))
            .collect();
        surreal_expr!(
            "{ {}RETURN ({}) }",
            (Expression::from_vec(lets, "")),
            (select.render())
        )
    }
}

/// `expr` with each [`SET_TOTAL`] block in it read as `$set_<n>`, its total
/// added to `totals` under its text unless an equal one is there. A block is
/// replaced whole: nothing inside it is looked at.
fn hoist_totals(expr: Expr, totals: &mut Vec<(String, Expr)>) -> Expr {
    if expr.template == SET_TOTAL {
        let text = expr.preview();
        let n = match totals.iter().position(|(seen, _)| *seen == text) {
            Some(n) => n,
            None => {
                let total = match expr.parameters.first() {
                    Some(ExpressiveEnum::Nested(total)) => total.clone(),
                    _ => expr.clone(),
                };
                totals.push((text, total));
                totals.len() - 1
            }
        };
        return Expression::new(format!("$set_{n}"), vec![]);
    }
    let parameters = expr
        .parameters
        .into_iter()
        .map(|parameter| match parameter {
            ExpressiveEnum::Nested(nested) => ExpressiveEnum::Nested(hoist_totals(nested, totals)),
            other => other,
        })
        .collect();
    Expression::new(expr.template, parameters)
}

impl<T: QueryResult> Expressive<AnySurrealType> for SurrealSelect<T> {
    fn expr(&self) -> Expr {
        self.render()
    }
}

/// `conditions` joined with `AND`. Next to another condition, one holding an
/// operator that binds looser than `AND` is wrapped, so
/// `x = $parent.id AND a OR b` can't read `b` rows of every parent.
/// Conditions without one render bare, as before.
pub(crate) fn and_all(conditions: Vec<Expr>) -> Expr {
    let many = conditions.len() > 1;
    let parts = conditions
        .into_iter()
        .map(|c| {
            if many && needs_group(&c) {
                surreal_expr!("({})", (c))
            } else {
                c
            }
        })
        .collect();
    Expression::from_vec(parts, " AND ")
}

/// Whether `condition` holds an operator that binds looser than `AND`
/// outside one pair of parentheses around all of it. It reads the
/// condition's shape (bound values as `?`, so nothing a user typed) with
/// quoted literals blanked; an unclosed quote wraps.
fn needs_group(condition: &Expr) -> bool {
    let Some(text) = unquoted(&shape(condition)) else {
        return true;
    };
    !enclosed(&text) && binds_looser_than_and(&text)
}

/// `expr`'s text with every bound value as `?`: what the templates say,
/// never a value a caller passed in.
fn shape(expr: &Expr) -> String {
    let mut out = String::new();
    let mut params = expr.parameters.iter();
    let mut parts = expr.template.split("{}").peekable();
    while let Some(part) = parts.next() {
        out.push_str(part);
        if parts.peek().is_some() {
            match params.next() {
                Some(ExpressiveEnum::Nested(nested)) => out.push_str(&shape(nested)),
                _ => out.push('?'),
            }
        }
    }
    out
}

/// `text` with quoted literals and identifiers (`'…'`, `"…"`, `` `…` ``,
/// `⟨…⟩`) blanked, or `None` when one isn't closed.
fn unquoted(text: &str) -> Option<String> {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        let close = match c {
            '\'' | '"' | '`' => c,
            '⟨' => '⟩',
            _ => {
                out.push(c);
                continue;
            }
        };
        out.push(' ');
        loop {
            match chars.next() {
                None => return None,
                Some('\\') => {
                    chars.next();
                }
                Some(x) if x == close => break,
                Some(_) => {}
            }
        }
    }
    Some(out)
}

/// Whether `surql` holds `OR` as a word (any spacing, any case), `||`, or a
/// null-coalescing `??` / `?:`. A match inside a sub-select only adds
/// parentheses.
fn binds_looser_than_and(surql: &str) -> bool {
    let upper = surql.to_ascii_uppercase();
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '$';
    let or_word = upper.match_indices("OR").any(|(at, _)| {
        !upper[..at].chars().next_back().is_some_and(word)
            && !upper[at + 2..].chars().next().is_some_and(word)
    });
    or_word || ["||", "??", "?:"].iter().any(|op| upper.contains(op))
}

/// Whether `text` (literals already blanked) is one parenthesised group:
/// its first `(` closes at its last character.
fn enclosed(text: &str) -> bool {
    let text = text.trim();
    if !text.starts_with('(') {
        return false;
    }
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return at + 1 == text.len();
                }
            }
            _ => {}
        }
    }
    false
}
