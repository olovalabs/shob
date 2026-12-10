// Adapted from Hex v3.7.0; see LICENSE.hex in src/local_cleanup.
use std::collections::{HashMap, HashSet};
use std::path::Path;

use tract_onnx::pb::tensor_proto::DataType;
use tract_onnx::pb::{GraphProto, ModelProto, NodeProto, TensorProto};
use tract_onnx::prelude::*;

/// Tract defaults to SingleThread even with multithread-mm enabled. Use its
/// scoped executor, never the process-wide Rayon pool or a global override.
fn executor() -> tract_linalg::multithread::Executor {
    static POOL: std::sync::OnceLock<tract_linalg::multithread::Executor> =
        std::sync::OnceLock::new();
    POOL.get_or_init(|| {
        tract_linalg::multithread::Executor::multithread_with_name(4, "shob-cleanup")
    })
    .clone()
}

type Runnable = std::sync::Arc<TypedRunnableModel>;

/// One loaded ONNX cleanup model ready to score variable-length windows.
pub struct Loaded {
    plan: Runnable,
    input_ids_slot: usize,
    attention_mask_slot: Option<usize>,
    input_count: usize,
    head_outputs: Vec<usize>,
}

impl Loaded {
    pub fn with_heads(
        path: &Path,
        heads: &[&str],
        expected_folds: Option<usize>,
    ) -> Result<Self, String> {
        let onnx = tract_onnx::onnx()
            .with_ignore_value_info(true)
            .with_ignore_output_shapes(true);
        let mut proto = onnx
            .proto_model_for_path(path)
            .map_err(|error| format!("could not read the cleanup ONNX model: {error}"))?;
        let graph = proto
            .graph
            .as_ref()
            .ok_or_else(|| "the cleanup ONNX model has no graph".to_owned())?;
        let (input_ids_slot, attention_mask_slot, input_count) = input_slots(graph)?;
        let head_outputs = head_output_slots(graph, heads)?;
        let folded = dequantize_dynamic_matmuls(&mut proto);
        if let Some(expected) = expected_folds
            && folded != expected
        {
            return Err(format!(
                "cleanup ONNX folded {folded} projections, expected {expected}"
            ));
        }

        let mut model = onnx
            .model_for_proto_model(&proto)
            .map_err(|error| format!("could not parse the cleanup ONNX model: {error}"))?;
        let seq_len = model.symbols.sym("seq_len");
        let fact = InferenceFact::dt_shape(i64::datum_type(), tvec!(1.to_dim(), seq_len.to_dim()));
        for slot in 0..input_count {
            model
                .set_input_fact(slot, fact.clone())
                .map_err(|error| format!("could not bind cleanup input {slot}: {error}"))?;
        }
        let plan = model
            .into_optimized()
            .and_then(TypedModel::into_runnable)
            .map_err(|error| format!("could not optimize the cleanup ONNX model: {error}"))?;
        Ok(Self {
            plan,
            input_ids_slot,
            attention_mask_slot,
            input_count,
            head_outputs,
        })
    }
}

/// Locates `input_ids` and optional `attention_mask` among the graph's real
/// (non-initializer) inputs.
fn input_slots(graph: &GraphProto) -> Result<(usize, Option<usize>, usize), String> {
    let initializers: HashSet<&str> = graph.initializer.iter().map(|t| t.name.as_str()).collect();
    let inputs: Vec<&str> = graph
        .input
        .iter()
        .map(|v| v.name.as_str())
        .filter(|name| !initializers.contains(name))
        .collect();
    if inputs.is_empty() {
        return Err("the cleanup ONNX model declares no inputs".into());
    }
    let input_ids_slot = inputs
        .iter()
        .position(|&name| name == "input_ids")
        .ok_or_else(|| "the cleanup ONNX model has no input_ids input".to_owned())?;
    let attention_mask_slot = inputs.iter().position(|&name| name == "attention_mask");
    let expected = 1 + usize::from(attention_mask_slot.is_some());
    if inputs.len() != expected {
        return Err(format!(
            "the cleanup ONNX model expects unexpected inputs: {inputs:?}"
        ));
    }
    Ok((input_ids_slot, attention_mask_slot, inputs.len()))
}

/// Locates the named head outputs by name in `graph`.
fn head_output_slots(graph: &GraphProto, names: &[&str]) -> Result<Vec<usize>, String> {
    let mut slots = vec![0; names.len()];
    for (head, wanted) in names.iter().enumerate() {
        slots[head] = graph
            .output
            .iter()
            .position(|o| o.name == *wanted)
            .ok_or_else(|| format!("the cleanup ONNX model is missing output {wanted}"))?;
    }
    Ok(slots)
}

/// One run over `input_ids`: each token's named heads.
pub fn run_heads(
    model: &Loaded,
    input_ids: &[i32],
    widths: &[usize],
) -> Result<Vec<Vec<f32>>, String> {
    run_heads_with_executor(model, input_ids, widths, executor())
}

pub fn run_heads_with_executor(
    model: &Loaded,
    input_ids: &[i32],
    widths: &[usize],
    executor: tract_linalg::multithread::Executor,
) -> Result<Vec<Vec<f32>>, String> {
    if widths.len() != model.head_outputs.len() {
        return Err("cleanup head count mismatch".into());
    }
    let count = input_ids.len();
    if count == 0 {
        return Err("the cleanup model was given no words".into());
    }
    let ids: Vec<i64> = input_ids.iter().map(|&id| i64::from(id)).collect();
    let ids_tensor = tract_ndarray::Array2::from_shape_vec((1, count), ids)
        .map_err(|error| error.to_string())?
        .into_tensor();

    let mut inputs: TVec<TValue> = tvec![TValue::from(ids_tensor.clone()); model.input_count];
    inputs[model.input_ids_slot] = ids_tensor.into();
    if let Some(mask_slot) = model.attention_mask_slot {
        let mask_tensor = tract_ndarray::Array2::from_shape_vec((1, count), vec![1_i64; count])
            .map_err(|error| error.to_string())?
            .into_tensor();
        inputs[mask_slot] = mask_tensor.into();
    }

    let outputs =
        tract_linalg::multithread::multithread_tract_scope(executor, || model.plan.run(inputs))
            .map_err(|error| format!("the cleanup ONNX model failed to run: {error}"))?;

    let slice = |slot: usize, classes: usize| -> Result<&[f32], String> {
        let tensor = outputs
            .get(slot)
            .ok_or_else(|| "the cleanup ONNX model returned too few outputs".to_owned())?;
        if tensor.shape() != [1, count, classes] {
            return Err("cleanup ONNX output shape must be [1, T, classes]".into());
        }
        let view = tensor
            .try_as_plain_ram()
            .and_then(|plain| plain.as_slice::<f32>())
            .map_err(|error| format!("the cleanup ONNX output is not f32: {error}"))?;
        let expected = count * classes;
        if view.iter().any(|v| !v.is_finite()) {
            return Err("the cleanup ONNX output contains non-finite values".into());
        }
        if view.len() != expected {
            return Err(format!(
                "the cleanup ONNX output has {} values, expected {expected}",
                view.len()
            ));
        }
        Ok(view)
    };

    widths
        .iter()
        .enumerate()
        .map(|(i, &width)| slice(model.head_outputs[i], width).map(<[f32]>::to_vec))
        .collect()
}

/// Folds `DynamicQuantizeLinear -> MatMulInteger -> Cast(f32) -> Mul(scales)`
/// subgraphs with constant INT8/UINT8 weights into plain `f32` `MatMul` nodes.
///
/// Returns how many projections were folded (0 on an already-FP32 model).
pub(super) fn dequantize_dynamic_matmuls(proto: &mut ModelProto) -> usize {
    let Some(graph) = proto.graph.as_mut() else {
        return 0;
    };
    let inits: HashMap<String, usize> = graph
        .initializer
        .iter()
        .enumerate()
        .map(|(index, tensor)| (tensor.name.clone(), index))
        .collect();
    let producers: HashMap<String, usize> = graph
        .node
        .iter()
        .enumerate()
        .flat_map(|(index, node)| node.output.iter().map(move |out| (out.clone(), index)))
        .collect();

    let mut replacements: HashMap<usize, NodeProto> = HashMap::new();
    let mut new_inits: Vec<TensorProto> = Vec::new();
    let mut dequantized_weights: HashMap<(String, Option<String>, String), String> = HashMap::new();

    for (index, mul_out) in graph.node.iter().enumerate() {
        if mul_out.op_type != "Mul" || mul_out.input.len() != 2 || mul_out.output.len() != 1 {
            continue;
        }
        let Some((x_f32, w_q_name, w_zp_name, w_scale_name)) = match_quant_matmul(
            graph,
            &inits,
            &producers,
            &mul_out.input[0],
            &mul_out.input[1],
        )
        .or_else(|| {
            match_quant_matmul(
                graph,
                &inits,
                &producers,
                &mul_out.input[1],
                &mul_out.input[0],
            )
        }) else {
            continue;
        };

        let key = (w_q_name.clone(), w_zp_name.clone(), w_scale_name.clone());
        let w_name = if let Some(existing) = dequantized_weights.get(&key) {
            existing.clone()
        } else {
            let Some(tensor) = dequantize_weight(
                &graph.initializer[inits[&w_q_name]],
                w_zp_name
                    .as_deref()
                    .map(|name| &graph.initializer[inits[name]]),
                &graph.initializer[inits[&w_scale_name]],
            ) else {
                continue;
            };
            let name = tensor.name.clone();
            new_inits.push(tensor);
            dequantized_weights.insert(key, name.clone());
            name
        };

        replacements.insert(
            index,
            NodeProto {
                input: vec![x_f32, w_name],
                output: mul_out.output.clone(),
                name: format!("{}__f32", mul_out.name),
                op_type: "MatMul".into(),
                ..Default::default()
            },
        );
    }

    let replaced = replacements.len();
    if replaced == 0 {
        return 0;
    }
    for (index, node) in replacements {
        graph.node[index] = node;
    }
    graph.initializer.extend(new_inits);
    prune_dead_nodes(graph);
    replaced
}

fn match_quant_matmul(
    graph: &GraphProto,
    inits: &HashMap<String, usize>,
    producers: &HashMap<String, usize>,
    cast_out: &str,
    scales_out: &str,
) -> Option<(String, String, Option<String>, String)> {
    let cast = &graph.node[*producers.get(cast_out)?];
    if cast.op_type != "Cast" || cast.input.len() != 1 {
        return None;
    }
    let mmi = &graph.node[*producers.get(&cast.input[0])?];
    if mmi.op_type != "MatMulInteger" || mmi.input.len() < 3 {
        return None;
    }
    let dql = &graph.node[*producers.get(&mmi.input[0])?];
    if dql.op_type != "DynamicQuantizeLinear" || dql.input.len() != 1 || dql.output.len() != 3 {
        return None;
    }
    if mmi.input[0] != dql.output[0] || mmi.input[2] != dql.output[2] {
        return None;
    }
    let scales_mul = &graph.node[*producers.get(scales_out)?];
    if scales_mul.op_type != "Mul" || scales_mul.input.len() != 2 {
        return None;
    }
    let w_scale_name = if scales_mul.input[0] == dql.output[1] {
        scales_mul.input[1].clone()
    } else if scales_mul.input[1] == dql.output[1] {
        scales_mul.input[0].clone()
    } else {
        return None;
    };
    let w_q_name = mmi.input[1].clone();
    let w_zp_name = mmi.input.get(3).filter(|name| !name.is_empty()).cloned();
    if !inits.contains_key(&w_q_name) || !inits.contains_key(&w_scale_name) {
        return None;
    }
    if let Some(ref zp) = w_zp_name
        && !inits.contains_key(zp)
    {
        return None;
    }
    Some((dql.input[0].clone(), w_q_name, w_zp_name, w_scale_name))
}

fn dequantize_weight(
    w_q_tensor: &TensorProto,
    w_zp_tensor: Option<&TensorProto>,
    w_scale_tensor: &TensorProto,
) -> Option<TensorProto> {
    if w_q_tensor.dims.len() != 2 {
        return None;
    }
    let rows = usize::try_from(w_q_tensor.dims[0]).ok()?;
    let cols = usize::try_from(w_q_tensor.dims[1]).ok()?;
    let w_q = tensor_to_f32(w_q_tensor)?;
    let w_scale = tensor_to_f32(w_scale_tensor)?;
    let w_zp = match w_zp_tensor {
        Some(tensor) => tensor_to_f32(tensor)?,
        None => vec![0.0],
    };
    if w_q.len() != rows.checked_mul(cols)? {
        return None;
    }
    if !(w_scale.len() == 1 || w_scale.len() == cols) {
        return None;
    }
    if !(w_zp.len() == 1 || w_zp.len() == cols) {
        return None;
    }
    let mut raw_data = Vec::with_capacity(w_q.len() * 4);
    for (index, &q) in w_q.iter().enumerate() {
        let col = index % cols;
        let zp = if w_zp.len() == 1 { w_zp[0] } else { w_zp[col] };
        let scale = if w_scale.len() == 1 {
            w_scale[0]
        } else {
            w_scale[col]
        };
        raw_data.extend_from_slice(&((q - zp) * scale).to_le_bytes());
    }
    Some(TensorProto {
        dims: w_q_tensor.dims.clone(),
        data_type: DataType::Float as i32,
        name: format!("{}__dequant_f32", w_q_tensor.name),
        raw_data,
        ..Default::default()
    })
}

pub(super) fn tensor_to_f32(tensor: &TensorProto) -> Option<Vec<f32>> {
    let dt = DataType::try_from(tensor.data_type).ok()?;
    match dt {
        DataType::Float => {
            if !tensor.float_data.is_empty() {
                Some(tensor.float_data.clone())
            } else if !tensor.raw_data.is_empty() {
                let (chunks, remainder) = tensor.raw_data.as_chunks::<4>();
                remainder
                    .is_empty()
                    .then(|| chunks.iter().copied().map(f32::from_le_bytes).collect())
            } else {
                None
            }
        }
        DataType::Int8 => {
            if !tensor.raw_data.is_empty() {
                Some(
                    tensor
                        .raw_data
                        .iter()
                        .map(|&b| f32::from(b as i8))
                        .collect(),
                )
            } else if !tensor.int32_data.is_empty() {
                Some(
                    tensor
                        .int32_data
                        .iter()
                        .map(|&v| f32::from(v as i8))
                        .collect(),
                )
            } else {
                None
            }
        }
        DataType::Uint8 => {
            if !tensor.raw_data.is_empty() {
                Some(tensor.raw_data.iter().map(|&b| f32::from(b)).collect())
            } else if !tensor.int32_data.is_empty() {
                Some(
                    tensor
                        .int32_data
                        .iter()
                        .map(|&v| f32::from(v as u8))
                        .collect(),
                )
            } else {
                None
            }
        }
        _ => None,
    }
}

fn prune_dead_nodes(graph: &mut GraphProto) {
    let mut live: HashSet<String> = graph.output.iter().map(|o| o.name.clone()).collect();
    let mut keep = vec![false; graph.node.len()];
    for index in (0..graph.node.len()).rev() {
        if graph.node[index].output.iter().any(|o| live.contains(o)) {
            keep[index] = true;
            for input in &graph.node[index].input {
                live.insert(input.clone());
            }
        }
    }
    let mut cursor = 0;
    graph.node.retain(|_| {
        let kept = keep[cursor];
        cursor += 1;
        kept
    });
    graph
        .initializer
        .retain(|tensor| live.contains(&tensor.name));
}
