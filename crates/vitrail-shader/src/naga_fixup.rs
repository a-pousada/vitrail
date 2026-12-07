//! Clean-room Naga IR normalization pass for HLSL-flavored Wallpaper Engine GLSL.
//!
//! `naga::front::glsl` parses several HLSL idioms that Wallpaper Engine allows (such as
//! `bool * float` or implicit vector-to-scalar truncation `float x = vec2_expr;`) into IR
//! nodes that `naga::valid::Validator` subsequently rejects. This pass normalizes those
//! type mismatches directly on the typed Naga IR before validation and WGSL emission.

use naga::{
    Arena, BinaryOperator, Block, Expression, Function, Handle, Literal, Module, Range, Scalar,
    ScalarKind, Statement, SwizzleComponent, Type, TypeInner, VectorSize,
};

pub fn normalize_hlsl_ir(module: &mut Module) {
    // 1. Regular helper functions
    let fn_handles: Vec<Handle<Function>> = module.functions.iter().map(|(h, _)| h).collect();
    for fh in fn_handles {
        let mut func = std::mem::take(&mut module.functions[fh]);
        normalize_function(module, &mut func);
        module.functions[fh] = func;
    }

    // 2. Entry points
    let mut entry_points = std::mem::take(&mut module.entry_points);
    for ep in &mut entry_points {
        normalize_function(module, &mut ep.function);
    }
    module.entry_points = entry_points;
}

struct BoolMulReplacement {
    target_old_idx: usize,
    cond_old: Handle<Expression>,
    num_old: Handle<Expression>,
    zero_expr: Expression,
    span: naga::Span,
}

fn normalize_function(module: &mut Module, func: &mut Function) {
    // Pass 1: Find any `bool * numeric` / `numeric * bool` arithmetic expressions.
    let mut replacements: Vec<BoolMulReplacement> = Vec::new();
    for (h, expr) in func.expressions.iter() {
        let Expression::Binary {
            op: BinaryOperator::Multiply,
            left,
            right,
        } = *expr
        else {
            continue;
        };
        let span = func.expressions.get_span(h);
        let (Some(tl), Some(tr)) = (
            infer_expr_type(module, func, left),
            infer_expr_type(module, func, right),
        ) else {
            continue;
        };
        let l_is_bool = matches!(
            tl,
            TypeInner::Scalar(Scalar {
                kind: ScalarKind::Bool,
                ..
            })
        );
        let r_is_bool = matches!(
            tr,
            TypeInner::Scalar(Scalar {
                kind: ScalarKind::Bool,
                ..
            })
        );
        if l_is_bool && is_numeric_value(&tr) {
            replacements.push(BoolMulReplacement {
                target_old_idx: h.index(),
                cond_old: left,
                num_old: right,
                zero_expr: make_zero_value(module, tr, span),
                span,
            });
        } else if r_is_bool && is_numeric_value(&tl) {
            replacements.push(BoolMulReplacement {
                target_old_idx: h.index(),
                cond_old: right,
                num_old: left,
                zero_expr: make_zero_value(module, tl, span),
                span,
            });
        }
    }

    // Prepend pre-emitted zero expressions at the front of `func.expressions` so every
    // `Select { condition, accept, reject: zero_h }` satisfies Naga's handle-order invariant
    // (`zero_h < target_h`), then remap all existing expression handles in expressions & body.
    if !replacements.is_empty() {
        let old_arena = std::mem::take(&mut func.expressions);
        let mut new_arena = Arena::new();
        let mut zero_handles = Vec::with_capacity(replacements.len());
        for rep in &replacements {
            zero_handles.push(new_arena.append(rep.zero_expr.clone(), rep.span));
        }

        let mut old_to_new: Vec<Handle<Expression>> = Vec::with_capacity(old_arena.len());
        let old_entries: Vec<(Expression, naga::Span)> = old_arena
            .iter()
            .map(|(h, e)| (e.clone(), old_arena.get_span(h)))
            .collect();
        for (expr, span) in old_entries {
            let new_h = new_arena.append(expr, span);
            old_to_new.push(new_h);
        }

        let map = |h: &mut Handle<Expression>| {
            *h = old_to_new[h.index()];
        };

        // Remap inner handles of all copied expressions
        let copied_handles: Vec<Handle<Expression>> = old_to_new.clone();
        for new_h in copied_handles {
            remap_expression(&mut new_arena[new_h], &map);
        }

        // Apply `bool * num` -> `Select { condition, accept: num, reject: zero }`
        for (rep, &zero_h) in replacements.iter().zip(zero_handles.iter()) {
            let target_h = old_to_new[rep.target_old_idx];
            new_arena[target_h] = Expression::Select {
                condition: old_to_new[rep.cond_old.index()],
                accept: old_to_new[rep.num_old.index()],
                reject: zero_h,
            };
        }

        func.expressions = new_arena;
        for (_, lv) in func.local_variables.iter_mut() {
            if let Some(init) = &mut lv.init {
                *init = old_to_new[init.index()];
            }
        }
        remap_block(&mut func.body, &old_to_new);
    }

    // Pass 2: Normalize `Statement::Store { pointer, value }` mismatches (e.g., HLSL
    // implicit truncation `float x = vec2_expr;`, `vec2 x = vec4_expr;`, scalar splat
    // `vec3 x = float_expr;`, or scalar numeric conversion).
    let mut body = std::mem::take(&mut func.body);
    normalize_block(module, func, &mut body);
    func.body = body;
}

fn remap_expression(expr: &mut Expression, map: &impl Fn(&mut Handle<Expression>)) {
    match expr {
        Expression::Compose { components, .. } => {
            for c in components {
                map(c);
            }
        }
        Expression::Access { base, index } => {
            map(base);
            map(index);
        }
        Expression::AccessIndex { base, .. } => map(base),
        Expression::Splat { value, .. } => map(value),
        Expression::Swizzle { vector, .. } => map(vector),
        Expression::Load { pointer } => map(pointer),
        Expression::ImageSample {
            image,
            sampler,
            coordinate,
            array_index,
            offset,
            level,
            depth_ref,
            ..
        } => {
            map(image);
            map(sampler);
            map(coordinate);
            if let Some(a) = array_index {
                map(a);
            }
            if let Some(o) = offset {
                map(o);
            }
            match level {
                naga::SampleLevel::Exact(e) | naga::SampleLevel::Bias(e) => map(e),
                naga::SampleLevel::Gradient { x, y } => {
                    map(x);
                    map(y);
                }
                naga::SampleLevel::Auto | naga::SampleLevel::Zero => {}
            }
            if let Some(d) = depth_ref {
                map(d);
            }
        }
        Expression::ImageLoad {
            image,
            coordinate,
            array_index,
            sample,
            level,
        } => {
            map(image);
            map(coordinate);
            if let Some(a) = array_index {
                map(a);
            }
            if let Some(s) = sample {
                map(s);
            }
            if let Some(l) = level {
                map(l);
            }
        }
        Expression::ImageQuery { image, query } => {
            map(image);
            if let naga::ImageQuery::Size { level: Some(l) } = query {
                map(l);
            }
        }
        Expression::Unary { expr, .. } => map(expr),
        Expression::Binary { left, right, .. } => {
            map(left);
            map(right);
        }
        Expression::Select {
            condition,
            accept,
            reject,
        } => {
            map(condition);
            map(accept);
            map(reject);
        }
        Expression::Derivative { expr, .. } => map(expr),
        Expression::Relational { argument, .. } => map(argument),
        Expression::Math {
            arg,
            arg1,
            arg2,
            arg3,
            ..
        } => {
            map(arg);
            if let Some(a) = arg1 {
                map(a);
            }
            if let Some(a) = arg2 {
                map(a);
            }
            if let Some(a) = arg3 {
                map(a);
            }
        }
        Expression::As { expr, .. } => map(expr),
        Expression::ArrayLength(e) => map(e),
        Expression::RayQueryGetIntersection { query, .. } => map(query),
        Expression::RayQueryVertexPositions { query, .. } => map(query),
        Expression::Literal(_)
        | Expression::Constant(_)
        | Expression::Override(_)
        | Expression::ZeroValue(_)
        | Expression::FunctionArgument(_)
        | Expression::GlobalVariable(_)
        | Expression::LocalVariable(_)
        | Expression::CallResult(_)
        | Expression::AtomicResult { .. }
        | Expression::WorkGroupUniformLoadResult { .. }
        | Expression::SubgroupBallotResult
        | Expression::SubgroupOperationResult { .. }
        | Expression::RayQueryProceedResult
        | Expression::CooperativeLoad { .. }
        | Expression::CooperativeMultiplyAdd { .. } => {}
    }
}

fn remap_block(block: &mut Block, old_to_new: &[Handle<Expression>]) {
    let map = |h: &mut Handle<Expression>| {
        *h = old_to_new[h.index()];
    };
    for stmt in block.iter_mut() {
        match stmt {
            Statement::Emit(range) => {
                if let Some((first, last)) = range.first_and_last() {
                    *range =
                        Range::new_from_bounds(old_to_new[first.index()], old_to_new[last.index()]);
                }
            }
            Statement::Block(inner) => remap_block(inner, old_to_new),
            Statement::If {
                condition,
                accept,
                reject,
            } => {
                map(condition);
                remap_block(accept, old_to_new);
                remap_block(reject, old_to_new);
            }
            Statement::Switch { selector, cases } => {
                map(selector);
                for case in cases {
                    remap_block(&mut case.body, old_to_new);
                }
            }
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => {
                remap_block(body, old_to_new);
                remap_block(continuing, old_to_new);
                if let Some(b) = break_if {
                    map(b);
                }
            }
            Statement::Return { value: Some(v) } => map(v),
            Statement::Store { pointer, value } => {
                map(pointer);
                map(value);
            }
            Statement::ImageStore {
                image,
                coordinate,
                array_index,
                value,
            } => {
                map(image);
                map(coordinate);
                if let Some(a) = array_index {
                    map(a);
                }
                map(value);
            }
            Statement::Atomic {
                pointer,
                value,
                result,
                ..
            } => {
                map(pointer);
                map(value);
                if let Some(r) = result {
                    map(r);
                }
            }
            Statement::ImageAtomic {
                image,
                coordinate,
                array_index,
                value,
                ..
            } => {
                map(image);
                map(coordinate);
                if let Some(a) = array_index {
                    map(a);
                }
                map(value);
            }
            Statement::WorkGroupUniformLoad { pointer, result } => {
                map(pointer);
                map(result);
            }
            Statement::Call {
                arguments, result, ..
            } => {
                for a in arguments {
                    map(a);
                }
                if let Some(r) = result {
                    map(r);
                }
            }
            Statement::SubgroupBallot { result, predicate } => {
                map(result);
                if let Some(p) = predicate {
                    map(p);
                }
            }
            Statement::SubgroupGather {
                argument, result, ..
            } => {
                map(argument);
                map(result);
            }
            Statement::SubgroupCollectiveOperation {
                argument, result, ..
            } => {
                map(argument);
                map(result);
            }
            Statement::Break
            | Statement::Continue
            | Statement::Return { value: None }
            | Statement::Kill
            | Statement::ControlBarrier(_)
            | Statement::MemoryBarrier(_)
            | Statement::RayQuery { .. }
            | Statement::RayPipelineFunction(_)
            | Statement::CooperativeStore { .. } => {}
        }
    }
}

fn normalize_block(module: &mut Module, func: &mut Function, block: &mut Block) {
    let old_stmts = std::mem::take(block);
    let mut new_block = Block::with_capacity(old_stmts.len());

    for (stmt, span) in old_stmts.span_into_iter() {
        match stmt {
            Statement::Store { pointer, value } => {
                let dst_ty = infer_pointer_pointee_type(module, func, pointer);
                let src_ty = infer_expr_type(module, func, value);
                let mut final_val = value;
                if let (Some(dst), Some(src)) = (dst_ty, src_ty)
                    && dst != src
                    && let Some(coerced) = build_coercion_expr(func, value, &src, &dst, span)
                {
                    new_block.push(
                        Statement::Emit(Range::new_from_bounds(coerced, coerced)),
                        span,
                    );
                    final_val = coerced;
                }
                new_block.push(
                    Statement::Store {
                        pointer,
                        value: final_val,
                    },
                    span,
                );
            }
            Statement::Block(mut inner) => {
                normalize_block(module, func, &mut inner);
                new_block.push(Statement::Block(inner), span);
            }
            Statement::If {
                condition,
                mut accept,
                mut reject,
            } => {
                normalize_block(module, func, &mut accept);
                normalize_block(module, func, &mut reject);
                new_block.push(
                    Statement::If {
                        condition,
                        accept,
                        reject,
                    },
                    span,
                );
            }
            Statement::Switch {
                selector,
                mut cases,
            } => {
                for case in &mut cases {
                    normalize_block(module, func, &mut case.body);
                }
                new_block.push(Statement::Switch { selector, cases }, span);
            }
            Statement::Loop {
                mut body,
                mut continuing,
                break_if,
            } => {
                normalize_block(module, func, &mut body);
                normalize_block(module, func, &mut continuing);
                new_block.push(
                    Statement::Loop {
                        body,
                        continuing,
                        break_if,
                    },
                    span,
                );
            }
            other => new_block.push(other, span),
        }
    }

    *block = new_block;
}

fn build_coercion_expr(
    func: &mut Function,
    value: Handle<Expression>,
    src: &TypeInner,
    dst: &TypeInner,
    span: naga::Span,
) -> Option<Handle<Expression>> {
    match (src, dst) {
        // Vector -> Scalar (HLSL implicit truncation `.x`)
        (TypeInner::Vector { scalar: s_sc, .. }, TypeInner::Scalar(d_sc)) if s_sc == d_sc => {
            Some(func.expressions.append(
                Expression::AccessIndex {
                    base: value,
                    index: 0,
                },
                span,
            ))
        }
        // Larger Vector -> Smaller Vector (HLSL implicit truncation `.xy` / `.xyz`)
        (
            TypeInner::Vector {
                size: s_sz,
                scalar: s_sc,
            },
            TypeInner::Vector {
                size: d_sz,
                scalar: d_sc,
            },
        ) if s_sc == d_sc && (*s_sz as u8) > (*d_sz as u8) => {
            let pattern = [
                SwizzleComponent::X,
                SwizzleComponent::Y,
                SwizzleComponent::Z,
                SwizzleComponent::W,
            ];
            Some(func.expressions.append(
                Expression::Swizzle {
                    size: *d_sz,
                    vector: value,
                    pattern,
                },
                span,
            ))
        }
        // Scalar -> Vector (HLSL implicit splat)
        (TypeInner::Scalar(s_sc), TypeInner::Vector { size, scalar: d_sc }) if s_sc == d_sc => {
            Some(
                func.expressions
                    .append(Expression::Splat { size: *size, value }, span),
            )
        }
        // Scalar numeric conversion (e.g., Sint/Uint/Bool -> Float)
        (TypeInner::Scalar(s_sc), TypeInner::Scalar(d_sc)) if s_sc != d_sc => {
            Some(func.expressions.append(
                Expression::As {
                    expr: value,
                    kind: d_sc.kind,
                    convert: Some(d_sc.width),
                },
                span,
            ))
        }
        _ => None,
    }
}

fn is_numeric_value(ty: &TypeInner) -> bool {
    match ty {
        TypeInner::Scalar(s) => matches!(
            s.kind,
            ScalarKind::Float | ScalarKind::Sint | ScalarKind::Uint
        ),
        TypeInner::Vector { scalar, .. } => matches!(
            scalar.kind,
            ScalarKind::Float | ScalarKind::Sint | ScalarKind::Uint
        ),
        _ => false,
    }
}

fn make_zero_value(module: &mut Module, ty: TypeInner, span: naga::Span) -> Expression {
    if let TypeInner::Scalar(Scalar {
        kind: ScalarKind::Float,
        width: 4,
    }) = ty
    {
        return Expression::Literal(Literal::F32(0.0));
    }
    let ty_h = module.types.insert(
        Type {
            name: None,
            inner: ty,
        },
        span,
    );
    Expression::ZeroValue(ty_h)
}

fn infer_pointer_pointee_type(
    module: &Module,
    func: &Function,
    ptr_h: Handle<Expression>,
) -> Option<TypeInner> {
    match &func.expressions[ptr_h] {
        Expression::LocalVariable(lv) => {
            Some(module.types[func.local_variables[*lv].ty].inner.clone())
        }
        Expression::GlobalVariable(gv) => {
            Some(module.types[module.global_variables[*gv].ty].inner.clone())
        }
        Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => {
            let base_ty = infer_pointer_pointee_type(module, func, *base)?;
            match base_ty {
                TypeInner::Vector { scalar, .. } => Some(TypeInner::Scalar(scalar)),
                TypeInner::Matrix { rows, scalar, .. } => {
                    Some(TypeInner::Vector { size: rows, scalar })
                }
                TypeInner::Array { base: elem, .. } => Some(module.types[elem].inner.clone()),
                TypeInner::Struct { members, .. } => {
                    if let Expression::AccessIndex { index, .. } = &func.expressions[ptr_h] {
                        members
                            .get(*index as usize)
                            .map(|m| module.types[m.ty].inner.clone())
                    } else {
                        None
                    }
                }
                _ => None,
            }
        }
        _ => None,
    }
}

fn infer_expr_type(module: &Module, func: &Function, h: Handle<Expression>) -> Option<TypeInner> {
    match &func.expressions[h] {
        Expression::Literal(lit) => Some(TypeInner::Scalar(lit.scalar())),
        Expression::Constant(c) => Some(module.types[module.constants[*c].ty].inner.clone()),
        Expression::Override(o) => Some(module.types[module.overrides[*o].ty].inner.clone()),
        Expression::ZeroValue(ty) => Some(module.types[*ty].inner.clone()),
        Expression::Compose { ty, .. } => Some(module.types[*ty].inner.clone()),
        Expression::FunctionArgument(idx) => func
            .arguments
            .get(*idx as usize)
            .map(|a| module.types[a.ty].inner.clone()),
        Expression::Load { pointer } => infer_pointer_pointee_type(module, func, *pointer),
        Expression::Splat { size, value } => match infer_expr_type(module, func, *value)? {
            TypeInner::Scalar(scalar) => Some(TypeInner::Vector {
                size: *size,
                scalar,
            }),
            _ => None,
        },
        Expression::Swizzle { size, vector, .. } => match infer_expr_type(module, func, *vector)? {
            TypeInner::Vector { scalar, .. } => Some(TypeInner::Vector {
                size: *size,
                scalar,
            }),
            _ => None,
        },
        Expression::Access { base, .. } | Expression::AccessIndex { base, .. } => {
            match infer_expr_type(module, func, *base)? {
                TypeInner::Vector { scalar, .. } => Some(TypeInner::Scalar(scalar)),
                TypeInner::Matrix { rows, scalar, .. } => {
                    Some(TypeInner::Vector { size: rows, scalar })
                }
                TypeInner::Array { base: elem, .. } => Some(module.types[elem].inner.clone()),
                _ => None,
            }
        }
        Expression::As {
            expr,
            kind,
            convert,
        } => {
            let base = infer_expr_type(module, func, *expr)?;
            let width = convert.unwrap_or(4);
            match base {
                TypeInner::Scalar(_) => Some(TypeInner::Scalar(Scalar { kind: *kind, width })),
                TypeInner::Vector { size, .. } => Some(TypeInner::Vector {
                    size,
                    scalar: Scalar { kind: *kind, width },
                }),
                _ => None,
            }
        }
        Expression::Unary { expr, .. } => infer_expr_type(module, func, *expr),
        Expression::Binary { op, left, right } => match op {
            BinaryOperator::Equal
            | BinaryOperator::NotEqual
            | BinaryOperator::Less
            | BinaryOperator::LessEqual
            | BinaryOperator::Greater
            | BinaryOperator::GreaterEqual
            | BinaryOperator::LogicalAnd
            | BinaryOperator::LogicalOr => {
                let tl = infer_expr_type(module, func, *left)?;
                match tl {
                    TypeInner::Vector { size, .. } => Some(TypeInner::Vector {
                        size,
                        scalar: Scalar::BOOL,
                    }),
                    _ => Some(TypeInner::Scalar(Scalar::BOOL)),
                }
            }
            _ => {
                let tl = infer_expr_type(module, func, *left);
                let tr = infer_expr_type(module, func, *right);
                match (tl, tr) {
                    (
                        Some(TypeInner::Matrix { rows, scalar, .. }),
                        Some(TypeInner::Vector { .. }),
                    ) => Some(TypeInner::Vector { size: rows, scalar }),
                    (Some(a @ TypeInner::Vector { .. }), _) => Some(a),
                    (_, Some(b @ TypeInner::Vector { .. })) => Some(b),
                    (
                        Some(TypeInner::Scalar(Scalar {
                            kind: ScalarKind::Bool,
                            ..
                        })),
                        Some(b),
                    ) => Some(b),
                    (
                        Some(a),
                        Some(TypeInner::Scalar(Scalar {
                            kind: ScalarKind::Bool,
                            ..
                        })),
                    ) => Some(a),
                    (Some(a), _) => Some(a),
                    (None, Some(b)) => Some(b),
                    (None, None) => None,
                }
            }
        },
        Expression::Select { accept, .. } => infer_expr_type(module, func, *accept),
        Expression::Relational { .. } => Some(TypeInner::Scalar(Scalar::BOOL)),
        Expression::ImageSample { .. } | Expression::ImageLoad { .. } => Some(TypeInner::Vector {
            size: VectorSize::Quad,
            scalar: Scalar::F32,
        }),
        Expression::CallResult(callee) => module.functions[*callee]
            .result
            .as_ref()
            .map(|r| module.types[r.ty].inner.clone()),
        Expression::Math { fun, arg, .. } => {
            use naga::MathFunction;
            match fun {
                MathFunction::Dot | MathFunction::Length | MathFunction::Distance => {
                    Some(TypeInner::Scalar(Scalar::F32))
                }
                _ => infer_expr_type(module, func, *arg),
            }
        }
        _ => None,
    }
}
