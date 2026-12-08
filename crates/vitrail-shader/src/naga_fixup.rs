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

struct VecBinaryTruncation {
    target_old_idx: usize,
    truncate_left: bool,
    target_size: VectorSize,
    span: naga::Span,
}

struct BoolBinOpCast {
    target_old_idx: usize,
    cast_left: bool,
    target_scalar: Scalar,
    splat_size: Option<VectorSize>,
    span: naga::Span,
}

struct FloatIndexCast {
    target_old_idx: usize,
    span: naga::Span,
}

fn scalar_of_numeric(ty: &TypeInner) -> Option<(Scalar, Option<VectorSize>)> {
    match ty {
        TypeInner::Scalar(s)
            if matches!(
                s.kind,
                ScalarKind::Float | ScalarKind::Sint | ScalarKind::Uint
            ) =>
        {
            Some((*s, None))
        }
        TypeInner::Vector { size, scalar }
            if matches!(
                scalar.kind,
                ScalarKind::Float | ScalarKind::Sint | ScalarKind::Uint
            ) =>
        {
            Some((*scalar, Some(*size)))
        }
        _ => None,
    }
}

fn is_elementwise_vector_binop(op: BinaryOperator) -> bool {
    matches!(
        op,
        BinaryOperator::Add
            | BinaryOperator::Subtract
            | BinaryOperator::Multiply
            | BinaryOperator::Divide
            | BinaryOperator::Modulo
            | BinaryOperator::Equal
            | BinaryOperator::NotEqual
            | BinaryOperator::Less
            | BinaryOperator::LessEqual
            | BinaryOperator::Greater
            | BinaryOperator::GreaterEqual
    )
}

fn normalize_function(module: &mut Module, func: &mut Function) {
    // Pass 1: Find any `bool * numeric` / `numeric * bool` arithmetic expressions and any
    // elementwise binary operations on vectors of mismatched lengths (e.g. HLSL `vec4 * vec2`
    // which implicitly truncates the wider vector to the narrower vector's width).
    let mut replacements: Vec<BoolMulReplacement> = Vec::new();
    let mut vec_truncs: Vec<VecBinaryTruncation> = Vec::new();
    let mut bool_casts: Vec<BoolBinOpCast> = Vec::new();
    let mut float_indices: Vec<FloatIndexCast> = Vec::new();
    for (h, expr) in func.expressions.iter() {
        let span = func.expressions.get_span(h);
        if let Expression::Access { index, .. } = *expr {
            if let Some(TypeInner::Scalar(Scalar {
                kind: ScalarKind::Float,
                ..
            })) = infer_expr_type(module, func, index)
            {
                float_indices.push(FloatIndexCast {
                    target_old_idx: h.index(),
                    span,
                });
            }
            continue;
        }
        let Expression::Binary { op, left, right } = *expr else {
            continue;
        };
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
        if op == BinaryOperator::Multiply {
            if l_is_bool && is_numeric_value(&tr) {
                replacements.push(BoolMulReplacement {
                    target_old_idx: h.index(),
                    cond_old: left,
                    num_old: right,
                    zero_expr: make_zero_value(module, tr, span),
                    span,
                });
                continue;
            } else if r_is_bool && is_numeric_value(&tl) {
                replacements.push(BoolMulReplacement {
                    target_old_idx: h.index(),
                    cond_old: right,
                    num_old: left,
                    zero_expr: make_zero_value(module, tl, span),
                    span,
                });
                continue;
            }
        } else if matches!(
            op,
            BinaryOperator::Add
                | BinaryOperator::Subtract
                | BinaryOperator::Divide
                | BinaryOperator::Modulo
        ) {
            if l_is_bool && let Some((target_scalar, splat_size)) = scalar_of_numeric(&tr) {
                bool_casts.push(BoolBinOpCast {
                    target_old_idx: h.index(),
                    cast_left: true,
                    target_scalar,
                    splat_size,
                    span,
                });
                continue;
            } else if r_is_bool && let Some((target_scalar, splat_size)) = scalar_of_numeric(&tl) {
                bool_casts.push(BoolBinOpCast {
                    target_old_idx: h.index(),
                    cast_left: false,
                    target_scalar,
                    splat_size,
                    span,
                });
                continue;
            }
        }
        if is_elementwise_vector_binop(op)
            && let (
                TypeInner::Vector {
                    size: sl,
                    scalar: scl,
                },
                TypeInner::Vector {
                    size: sr,
                    scalar: scr,
                },
            ) = (tl, tr)
            && scl == scr
            && sl != sr
        {
            let truncate_left = (sl as u8) > (sr as u8);
            let target_size = if truncate_left { sr } else { sl };
            vec_truncs.push(VecBinaryTruncation {
                target_old_idx: h.index(),
                truncate_left,
                target_size,
                span,
            });
        }
    }

    // Rebuild `func.expressions` preserving Naga's handle-order and `Statement::Emit` invariants:
    // - Pre-emitted zero constants go at the very front (`zero_h < target_h`).
    // - Inserted `Swizzle` truncations go immediately before their consuming `Binary` expression
    //   and are covered by `emit_start_for_old` in `Statement::Emit` range remapping.
    if !replacements.is_empty()
        || !vec_truncs.is_empty()
        || !bool_casts.is_empty()
        || !float_indices.is_empty()
    {
        let old_arena = std::mem::take(&mut func.expressions);
        let mut new_arena = Arena::new();
        let mut zero_handles = Vec::with_capacity(replacements.len());
        for rep in &replacements {
            zero_handles.push(new_arena.append(rep.zero_expr.clone(), rep.span));
        }

        let old_entries: Vec<(Expression, naga::Span)> = old_arena
            .iter()
            .map(|(h, e)| (e.clone(), old_arena.get_span(h)))
            .collect();
        let mut trunc_by_old: Vec<Option<usize>> = vec![None; old_entries.len()];
        for (ti, t) in vec_truncs.iter().enumerate() {
            trunc_by_old[t.target_old_idx] = Some(ti);
        }
        let mut bool_cast_by_old: Vec<Option<usize>> = vec![None; old_entries.len()];
        for (bi, b) in bool_casts.iter().enumerate() {
            bool_cast_by_old[b.target_old_idx] = Some(bi);
        }
        let mut float_idx_by_old: Vec<Option<usize>> = vec![None; old_entries.len()];
        for (fi, f) in float_indices.iter().enumerate() {
            float_idx_by_old[f.target_old_idx] = Some(fi);
        }

        let mut old_to_new: Vec<Handle<Expression>> = Vec::with_capacity(old_entries.len());
        let mut emit_start_for_old: Vec<Handle<Expression>> = Vec::with_capacity(old_entries.len());
        let mut inserted_swizzles: Vec<(Handle<Expression>, Handle<Expression>, bool)> = Vec::new();
        let mut inserted_bool_casts: Vec<(Handle<Expression>, Handle<Expression>, bool)> =
            Vec::new();
        let mut inserted_float_casts: Vec<(Handle<Expression>, Handle<Expression>)> = Vec::new();
        let swizzle_pattern = [
            SwizzleComponent::X,
            SwizzleComponent::Y,
            SwizzleComponent::Z,
            SwizzleComponent::W,
        ];

        for (old_idx, (expr, span)) in old_entries.into_iter().enumerate() {
            if let Some(ti) = trunc_by_old[old_idx]
                && let Expression::Binary { op, left, right } = expr
            {
                let t = &vec_truncs[ti];
                let wider_old = if t.truncate_left { left } else { right };
                let swiz_h = new_arena.append(
                    Expression::Swizzle {
                        size: t.target_size,
                        vector: wider_old,
                        pattern: swizzle_pattern,
                    },
                    t.span,
                );
                let new_bin = if t.truncate_left {
                    Expression::Binary {
                        op,
                        left: swiz_h,
                        right,
                    }
                } else {
                    Expression::Binary {
                        op,
                        left,
                        right: swiz_h,
                    }
                };
                let new_h = new_arena.append(new_bin, span);
                inserted_swizzles.push((swiz_h, new_h, t.truncate_left));
                emit_start_for_old.push(swiz_h);
                old_to_new.push(new_h);
            } else if let Some(bi) = bool_cast_by_old[old_idx]
                && let Expression::Binary { op, left, right } = expr
            {
                let b = &bool_casts[bi];
                let bool_old = if b.cast_left { left } else { right };
                let as_h = new_arena.append(
                    Expression::As {
                        expr: bool_old,
                        kind: b.target_scalar.kind,
                        convert: Some(b.target_scalar.width),
                    },
                    b.span,
                );
                let cast_h = if let Some(sz) = b.splat_size {
                    new_arena.append(
                        Expression::Splat {
                            size: sz,
                            value: as_h,
                        },
                        b.span,
                    )
                } else {
                    as_h
                };
                let new_bin = if b.cast_left {
                    Expression::Binary {
                        op,
                        left: cast_h,
                        right,
                    }
                } else {
                    Expression::Binary {
                        op,
                        left,
                        right: cast_h,
                    }
                };
                let new_h = new_arena.append(new_bin, span);
                inserted_bool_casts.push((as_h, new_h, b.cast_left));
                emit_start_for_old.push(as_h);
                old_to_new.push(new_h);
            } else if let Some(fi) = float_idx_by_old[old_idx]
                && let Expression::Access { base, index } = expr
            {
                let f = &float_indices[fi];
                let as_h = new_arena.append(
                    Expression::As {
                        expr: index,
                        kind: ScalarKind::Sint,
                        convert: Some(4),
                    },
                    f.span,
                );
                let new_h = new_arena.append(Expression::Access { base, index: as_h }, span);
                inserted_float_casts.push((as_h, new_h));
                emit_start_for_old.push(as_h);
                old_to_new.push(new_h);
            } else {
                let new_h = new_arena.append(expr, span);
                emit_start_for_old.push(new_h);
                old_to_new.push(new_h);
            }
        }

        let map = |h: &mut Handle<Expression>| {
            *h = old_to_new[h.index()];
        };

        // Remap inner handles of all non-transformed copied expressions
        for (old_idx, &new_h) in old_to_new.iter().enumerate() {
            if trunc_by_old[old_idx].is_none()
                && bool_cast_by_old[old_idx].is_none()
                && float_idx_by_old[old_idx].is_none()
            {
                remap_expression(&mut new_arena[new_h], &map);
            }
        }
        // Remap inserted swizzles and the non-swizzled operand of each truncated binary op
        for &(swiz_h, bin_h, truncate_left) in &inserted_swizzles {
            remap_expression(&mut new_arena[swiz_h], &map);
            if let Expression::Binary { left, right, .. } = &mut new_arena[bin_h] {
                if truncate_left {
                    map(right);
                } else {
                    map(left);
                }
            }
        }
        // Remap inserted bool->numeric casts and the other operand of each binary op
        for &(as_h, bin_h, cast_left) in &inserted_bool_casts {
            remap_expression(&mut new_arena[as_h], &map);
            if let Expression::Binary { left, right, .. } = &mut new_arena[bin_h] {
                if cast_left {
                    map(right);
                } else {
                    map(left);
                }
            }
        }
        // Remap inserted float->int index casts and the base of each Access expression
        for &(as_h, access_h) in &inserted_float_casts {
            remap_expression(&mut new_arena[as_h], &map);
            if let Expression::Access { base, .. } = &mut new_arena[access_h] {
                map(base);
            }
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
        remap_block(&mut func.body, &old_to_new, &emit_start_for_old);
    }

    // Pass 2: Normalize `LocalVariable.init` mismatches (e.g. HLSL `vec2 radial = 0.0;`).
    normalize_local_inits(module, func);

    // Pass 3: Normalize `Statement::Store`, `Statement::If`/`break_if`, and `Statement::Return`
    // type mismatches (HLSL implicit truncation, scalar splat, numeric conditions, return casts).
    let ret_ty = func
        .result
        .as_ref()
        .map(|r| module.types[r.ty].inner.clone());
    let mut body = std::mem::take(&mut func.body);
    normalize_block(module, func, &mut body, ret_ty.as_ref());
    func.body = body;
}

fn is_zero_const_expr(module: &Module, func: &Function, h: Handle<Expression>) -> bool {
    match &func.expressions[h] {
        Expression::ZeroValue(_) => true,
        Expression::Literal(lit) => match lit {
            Literal::F32(v) => *v == 0.0,
            Literal::F64(v) => *v == 0.0,
            Literal::I32(v) => *v == 0,
            Literal::U32(v) => *v == 0,
            Literal::Bool(v) => !*v,
            _ => false,
        },
        Expression::Constant(c) => match &module.global_expressions[module.constants[*c].init] {
            Expression::ZeroValue(_) => true,
            Expression::Literal(lit) => match lit {
                Literal::F32(v) => *v == 0.0,
                Literal::F64(v) => *v == 0.0,
                Literal::I32(v) => *v == 0,
                Literal::U32(v) => *v == 0,
                Literal::Bool(v) => !*v,
                _ => false,
            },
            _ => false,
        },
        _ => false,
    }
}

fn normalize_local_inits(module: &Module, func: &mut Function) {
    let lv_handles: Vec<Handle<naga::LocalVariable>> =
        func.local_variables.iter().map(|(h, _)| h).collect();
    let mut prepended_stmts: Vec<(Statement, naga::Span)> = Vec::new();
    for lv_h in lv_handles {
        let Some(init_h) = func.local_variables[lv_h].init else {
            continue;
        };
        let lv_ty_h = func.local_variables[lv_h].ty;
        let dst_ty = module.types[lv_ty_h].inner.clone();
        let Some(src_ty) = infer_expr_type(module, func, init_h) else {
            continue;
        };
        if dst_ty == src_ty {
            continue;
        }
        let span = func.expressions.get_span(init_h);
        if is_zero_const_expr(module, func, init_h) {
            let zero_h = func
                .expressions
                .append(Expression::ZeroValue(lv_ty_h), span);
            func.local_variables[lv_h].init = Some(zero_h);
        } else if let Some(coerced) = build_coercion_expr(func, init_h, &src_ty, &dst_ty, span) {
            func.local_variables[lv_h].init = None;
            let ptr_h = func
                .expressions
                .append(Expression::LocalVariable(lv_h), span);
            prepended_stmts.push((
                Statement::Emit(Range::new_from_bounds(coerced, coerced)),
                span,
            ));
            prepended_stmts.push((
                Statement::Store {
                    pointer: ptr_h,
                    value: coerced,
                },
                span,
            ));
        }
    }
    if !prepended_stmts.is_empty() {
        let old_body = std::mem::take(&mut func.body);
        let mut new_body = Block::with_capacity(prepended_stmts.len() + old_body.len());
        for (stmt, span) in prepended_stmts {
            new_body.push(stmt, span);
        }
        for (stmt, span) in old_body.span_into_iter() {
            new_body.push(stmt, span);
        }
        func.body = new_body;
    }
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

fn remap_block(
    block: &mut Block,
    old_to_new: &[Handle<Expression>],
    emit_start_for_old: &[Handle<Expression>],
) {
    let map = |h: &mut Handle<Expression>| {
        *h = old_to_new[h.index()];
    };
    for stmt in block.iter_mut() {
        match stmt {
            Statement::Emit(range) => {
                if let Some((first, last)) = range.first_and_last() {
                    *range = Range::new_from_bounds(
                        emit_start_for_old[first.index()],
                        old_to_new[last.index()],
                    );
                }
            }
            Statement::Block(inner) => remap_block(inner, old_to_new, emit_start_for_old),
            Statement::If {
                condition,
                accept,
                reject,
            } => {
                map(condition);
                remap_block(accept, old_to_new, emit_start_for_old);
                remap_block(reject, old_to_new, emit_start_for_old);
            }
            Statement::Switch { selector, cases } => {
                map(selector);
                for case in cases {
                    remap_block(&mut case.body, old_to_new, emit_start_for_old);
                }
            }
            Statement::Loop {
                body,
                continuing,
                break_if,
            } => {
                remap_block(body, old_to_new, emit_start_for_old);
                remap_block(continuing, old_to_new, emit_start_for_old);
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

fn coerce_numeric_to_bool(
    module: &mut Module,
    func: &mut Function,
    cond: Handle<Expression>,
    span: naga::Span,
) -> Option<(Handle<Expression>, Range<Expression>)> {
    let ty = infer_expr_type(module, func, cond)?;
    if let TypeInner::Scalar(sc) = ty
        && matches!(
            sc.kind,
            ScalarKind::Float | ScalarKind::Sint | ScalarKind::Uint
        )
    {
        let zero_expr = make_zero_value(module, TypeInner::Scalar(sc), span);
        let zero_h = func.expressions.append(zero_expr, span);
        let cmp_h = func.expressions.append(
            Expression::Binary {
                op: BinaryOperator::NotEqual,
                left: cond,
                right: zero_h,
            },
            span,
        );
        return Some((cmp_h, Range::new_from_bounds(cmp_h, cmp_h)));
    }
    None
}

fn normalize_block(
    module: &mut Module,
    func: &mut Function,
    block: &mut Block,
    ret_ty: Option<&TypeInner>,
) {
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
            Statement::Return { value: Some(val) } => {
                let mut final_val = val;
                if let Some(dst) = ret_ty
                    && let Some(src) = infer_expr_type(module, func, val)
                    && *dst != src
                    && let Some(coerced) = build_coercion_expr(func, val, &src, dst, span)
                {
                    new_block.push(
                        Statement::Emit(Range::new_from_bounds(coerced, coerced)),
                        span,
                    );
                    final_val = coerced;
                }
                new_block.push(
                    Statement::Return {
                        value: Some(final_val),
                    },
                    span,
                );
            }
            Statement::Block(mut inner) => {
                normalize_block(module, func, &mut inner, ret_ty);
                new_block.push(Statement::Block(inner), span);
            }
            Statement::If {
                mut condition,
                mut accept,
                mut reject,
            } => {
                if let Some((bool_h, emit_range)) =
                    coerce_numeric_to_bool(module, func, condition, span)
                {
                    new_block.push(Statement::Emit(emit_range), span);
                    condition = bool_h;
                }
                normalize_block(module, func, &mut accept, ret_ty);
                normalize_block(module, func, &mut reject, ret_ty);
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
                    normalize_block(module, func, &mut case.body, ret_ty);
                }
                new_block.push(Statement::Switch { selector, cases }, span);
            }
            Statement::Loop {
                mut body,
                mut continuing,
                mut break_if,
            } => {
                normalize_block(module, func, &mut body, ret_ty);
                normalize_block(module, func, &mut continuing, ret_ty);
                if let Some(cond) = break_if
                    && let Some((bool_h, emit_range)) =
                        coerce_numeric_to_bool(module, func, cond, span)
                {
                    continuing.push(Statement::Emit(emit_range), span);
                    break_if = Some(bool_h);
                }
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
                    (
                        Some(TypeInner::Vector { size: sl, scalar }),
                        Some(TypeInner::Vector { size: sr, .. }),
                    ) => Some(TypeInner::Vector {
                        size: if (sl as u8) <= (sr as u8) { sl } else { sr },
                        scalar,
                    }),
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
