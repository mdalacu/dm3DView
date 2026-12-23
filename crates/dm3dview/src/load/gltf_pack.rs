//! What a glTF file may pack its data in: the container itself (.glb), files beside it or
//! base64 text, and the meshopt and Draco compressions. All of it is unpacked into plain
//! buffers and the document changed to point there, so the reader need not know.

use std::path::Path;

use base64::Engine;
use serde_json::{Value, json};

use crate::model::Texture;

pub struct Parts {
    pub doc: gltf::Document,
    pub buffers: Vec<Vec<u8>>,
    pub notes: Vec<String>,
}

/// Extensions the viewer knows or may safely ignore; others get a note when a file cannot do
/// without them.
const KNOWN: [&str; 7] = [
    "KHR_mesh_quantization",
    "KHR_texture_transform",
    "KHR_materials_unlit",
    "KHR_materials_pbrSpecularGlossiness",
    "EXT_texture_webp",
    "KHR_draco_mesh_compression",
    "EXT_meshopt_compression",
];

fn num(v: &Value, key: &str) -> usize {
    v.get(key).and_then(Value::as_u64).unwrap_or(0) as usize
}

/// The JSON text and the binary chunk of a file.
fn container(raw: &[u8]) -> Result<(&[u8], Option<&[u8]>), String> {
    if !raw.starts_with(b"glTF") {
        return Ok((raw, None));
    }
    let u32_at = |i: usize| {
        raw.get(i..i + 4)
            .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    };
    if u32_at(4) != Some(2) {
        return Err("GLB of an old version (only 2 is supported)".into());
    }
    let (mut at, mut text, mut bin) = (12, None, None);
    while let (Some(n), Some(kind)) = (u32_at(at), raw.get(at + 4..at + 8)) {
        let end = (at + 8 + n).min(raw.len());
        let body = &raw[at + 8..end];
        match kind {
            b"JSON" => text = text.or(Some(body)),
            b"BIN\0" => bin = bin.or(Some(body)),
            _ => {}
        }
        at = end;
    }
    Ok((text.ok_or("GLB without a description")?, bin))
}

/// Data behind a URI: base64 text or a file next to the model.
fn fetch(uri: &str, path: &Path) -> Result<Vec<u8>, String> {
    if let Some(d) = uri.strip_prefix("data:") {
        let (_, d) = d.split_once(',').ok_or("damaged data in the file")?;
        return base64::engine::general_purpose::STANDARD
            .decode(d.trim())
            .map_err(|e| e.to_string());
    }
    let name = crate::percent_decode(uri);
    let p = super::sibling(path, &name).ok_or_else(|| format!("missing {name}"))?;
    std::fs::read(p).map_err(|e| format!("{name}: {e}"))
}

pub fn open(raw: &[u8], path: &Path) -> Result<Parts, String> {
    let (text, bin) = container(raw)?;
    let mut j: Value = serde_json::from_slice(text)
        .map_err(|_| "not a glTF file (damaged, or encrypted by the site it is from)")?;
    let mut notes = Vec::new();
    for e in j["extensionsRequired"].as_array().into_iter().flatten() {
        let e = e.as_str().unwrap_or("");
        if !KNOWN.contains(&e) {
            notes.push(format!("uses {e}, which is not supported"));
        }
    }
    let mut buffers = Vec::new();
    for b in j["buffers"].as_array().into_iter().flatten() {
        let data = match b.get("uri").and_then(Value::as_str) {
            Some(u) => fetch(u, path)?,
            // Without an address: the binary chunk, or a placeholder for packed data.
            None if buffers.is_empty() => bin.unwrap_or_default().to_vec(),
            None => Vec::new(),
        };
        buffers.push(data);
    }
    meshopt(&mut j, &mut buffers)?;
    draco(&mut j, &mut buffers)?;
    textures(&mut j);
    let text = serde_json::to_vec(&j).map_err(|e| e.to_string())?;
    let g = gltf::Gltf::from_slice_without_validation(&text).map_err(|e| format!("glTF: {e}"))?;
    Ok(Parts {
        doc: g.document,
        buffers,
        notes,
    })
}

/// Adds a buffer to the file and returns its number.
fn add_buffer(j: &mut Value, buffers: &mut Vec<Vec<u8>>, data: Vec<u8>) -> usize {
    if !j["buffers"].is_array() {
        j["buffers"] = json!([]);
    }
    if let Some(a) = j["buffers"].as_array_mut() {
        a.push(json!({ "byteLength": data.len() }));
    }
    buffers.push(data);
    buffers.len() - 1
}

fn meshopt(j: &mut Value, buffers: &mut Vec<Vec<u8>>) -> Result<(), String> {
    let n = j["bufferViews"].as_array().map_or(0, Vec::len);
    for i in 0..n {
        let v = &j["bufferViews"][i]["extensions"];
        let Some(e) = v
            .get("EXT_meshopt_compression")
            .or_else(|| v.get("KHR_meshopt_compression"))
        else {
            continue;
        };
        let at = num(e, "byteOffset");
        let src = buffers
            .get(num(e, "buffer"))
            .and_then(|b| b.get(at..at + num(e, "byteLength")))
            .ok_or("glTF: packed data missing")?;
        let text = |k: &str| e.get(k).and_then(Value::as_str).unwrap_or("NONE");
        let data = unpack(
            src,
            num(e, "count"),
            num(e, "byteStride"),
            text("mode"),
            text("filter"),
        )
        .ok_or("glTF: damaged meshopt data")?;
        let len = data.len();
        let b = add_buffer(j, buffers, data);
        let v = &mut j["bufferViews"][i];
        v["buffer"] = json!(b);
        v["byteOffset"] = json!(0);
        v["byteLength"] = json!(len);
        if let Some(o) = v.as_object_mut() {
            o.remove("extensions");
        }
    }
    Ok(())
}

/// One buffer view packed by meshoptimizer.
fn unpack(src: &[u8], count: usize, stride: usize, mode: &str, filter: &str) -> Option<Vec<u8>> {
    use meshopt::ffi;
    let len = count.checked_mul(stride)?;
    // Whatever the header claims, no packing is better than this.
    if len > src.len().saturating_mul(4096) + 65_536 {
        return None;
    }
    // Words, so that the numbers in it are aligned.
    let mut out = vec![0u32; len.div_ceil(4)];
    let (to, from, n) = (out.as_mut_ptr().cast(), src.as_ptr(), src.len());
    let fits = match mode {
        "ATTRIBUTES" => stride > 0 && stride <= 256 && stride.is_multiple_of(4),
        "TRIANGLES" => (stride == 2 || stride == 4) && count.is_multiple_of(3),
        "INDICES" => stride == 2 || stride == 4,
        _ => false,
    };
    if !fits {
        return None;
    }
    // SAFETY: `out` holds count × stride bytes, and the sizes are those the library asks for;
    // it checks the packed data itself.
    let ok = unsafe {
        match mode {
            "ATTRIBUTES" => ffi::meshopt_decodeVertexBuffer(to, count, stride, from, n),
            "TRIANGLES" => ffi::meshopt_decodeIndexBuffer(to, count, stride, from, n),
            _ => ffi::meshopt_decodeIndexSequence(to, count, stride, from, n),
        }
    };
    if ok != 0 {
        return None;
    }
    // SAFETY: as above; each filter works in place on count × stride bytes.
    unsafe {
        match filter {
            "OCTAHEDRAL" if stride == 4 || stride == 8 => {
                ffi::meshopt_decodeFilterOct(to, count, stride);
            }
            "QUATERNION" if stride == 8 => ffi::meshopt_decodeFilterQuat(to, count, stride),
            "EXPONENTIAL" => ffi::meshopt_decodeFilterExp(to, count, stride),
            "NONE" => {}
            _ => return None,
        }
    }
    Some(bytemuck::cast_slice(&out)[..len].to_vec())
}

fn draco(j: &mut Value, buffers: &mut Vec<Vec<u8>>) -> Result<(), String> {
    use draco_core::{DataType, DecodeLimits, MeshDecoder};
    let meshes = j["meshes"].as_array().map_or(0, Vec::len);
    for mi in 0..meshes {
        let prims = j["meshes"][mi]["primitives"].as_array().map_or(0, Vec::len);
        for pi in 0..prims {
            let prim = &j["meshes"][mi]["primitives"][pi];
            let Some(e) = prim["extensions"].get("KHR_draco_mesh_compression") else {
                continue;
            };
            let v = &j["bufferViews"][num(e, "bufferView")];
            let at = num(v, "byteOffset");
            let src = buffers
                .get(num(v, "buffer"))
                .and_then(|b| b.get(at..at + num(v, "byteLength")))
                .ok_or("glTF: packed data missing")?;
            let mesh = MeshDecoder::new()
                .decode_bytes(src, DecodeLimits::default())
                .map_err(|e| format!("glTF: damaged Draco data ({e:?})"))?;
            let mut idx = Vec::with_capacity(mesh.num_faces() * 12);
            for f in mesh.faces() {
                for p in f {
                    idx.extend_from_slice(&p.0.to_le_bytes());
                }
            }
            // Name, data, type of number, numbers per point, normalized.
            let mut new = vec![(None, idx, 5125, 1, false)];
            for (name, id) in e["attributes"].as_object().into_iter().flatten() {
                let Some(a) = mesh.attribute_by_unique_id(id.as_u64().unwrap_or(0) as u32) else {
                    continue;
                };
                let kind = match a.data_type() {
                    DataType::Int8 => 5120,
                    DataType::Uint8 => 5121,
                    DataType::Int16 => 5122,
                    DataType::Uint16 => 5123,
                    DataType::Uint32 => 5125,
                    DataType::Float32 => 5126,
                    _ => continue,
                };
                let old = prim["attributes"].get(name).and_then(Value::as_u64);
                let norm = old
                    .and_then(|i| j["accessors"][i as usize]["normalized"].as_bool())
                    .unwrap_or(a.normalized());
                let data = a
                    .read_packed_bytes(mesh.num_points())
                    .map_err(|e| format!("glTF: damaged Draco data ({e:?})"))?;
                new.push((Some(name.clone()), data, kind, a.num_components(), norm));
            }
            for (name, data, kind, n, norm) in new {
                let size = match kind {
                    5120 | 5121 => 1,
                    5122 | 5123 => 2,
                    _ => 4,
                } * usize::from(n);
                let (len, count) = (data.len(), data.len() / size);
                let b = add_buffer(j, buffers, data);
                let ty = ["SCALAR", "VEC2", "VEC3", "VEC4"][usize::from(n).clamp(1, 4) - 1];
                let views = j["bufferViews"].as_array_mut().ok_or("glTF: no views")?;
                views.push(json!({ "buffer": b, "byteLength": len }));
                let view = views.len() - 1;
                let accs = j["accessors"].as_array_mut().ok_or("glTF: no accessors")?;
                accs.push(json!({
                    "bufferView": view, "componentType": kind, "count": count,
                    "type": ty, "normalized": norm
                }));
                let acc = accs.len() - 1;
                let prim = &mut j["meshes"][mi]["primitives"][pi];
                match name {
                    Some(n) => prim["attributes"][n] = json!(acc),
                    None => prim["indices"] = json!(acc),
                }
            }
        }
    }
    Ok(())
}

/// WebP images are named in an extension; a texture without any image gets an empty one, which
/// is told when it is read.
fn textures(j: &mut Value) {
    let mut missing = Vec::new();
    // Not by index: that would add what is missing.
    let list = j.get_mut("textures").and_then(Value::as_array_mut);
    for (i, t) in list.into_iter().flatten().enumerate() {
        if let Some(s) = t["extensions"]["EXT_texture_webp"].get("source").cloned() {
            t["source"] = s;
        }
        if t.get("source").is_none() {
            missing.push(i);
        }
        if let Some(o) = t.as_object_mut() {
            o.remove("extensions");
        }
    }
    if missing.is_empty() {
        return;
    }
    if !j["images"].is_array() {
        j["images"] = json!([]);
    }
    let n = j["images"].as_array().map_or(0, Vec::len);
    if let Some(a) = j["images"].as_array_mut() {
        a.push(json!({ "uri": "data:," }));
    }
    for i in missing {
        j["textures"][i]["source"] = json!(n);
    }
}

pub fn image(img: &gltf::Image, buffers: &[Vec<u8>], path: &Path) -> Result<Texture, String> {
    let owned;
    let data = match img.source() {
        gltf::image::Source::View { view, .. } => buffers
            .get(view.buffer().index())
            .and_then(|b| b.get(view.offset()..view.offset() + view.length()))
            .ok_or("its data is missing")?,
        gltf::image::Source::Uri { uri, .. } => {
            owned = fetch(uri, path)?;
            &owned
        }
    };
    if data.is_empty() {
        return Err("a kind of image that is not supported".into());
    }
    super::decode_texture(data)
}
