//! Gives the skeleton of a rigged humanoid GLB standard bone names.
//!
//! UniRig names its bones `bone_0`, `bone_1`, … and their number and order change from
//! character to character, so Kimodo cannot tell which one is the hips or the head.
//! The roles are found from the skeleton's shape instead: the hips are the first joint
//! that branches into spine and legs, the chest is where the spine branches into neck and
//! arms, and left and right come from the bones' positions.
use std::collections::HashMap;

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

type Matrix = [f64; 16];

const IDENTITY: Matrix = [
    1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.,
];

/// Column-major product `a * b`.
fn multiply(a: &Matrix, b: &Matrix) -> Matrix {
    let mut out = [0.0; 16];
    for column in 0..4 {
        for row in 0..4 {
            out[column * 4 + row] = (0..4).map(|k| a[k * 4 + row] * b[column * 4 + k]).sum();
        }
    }
    out
}

fn local_matrix(node: &Value) -> Matrix {
    let numbers = |key: &str, n: usize| -> Option<Vec<f64>> {
        let values: Vec<f64> = node[key]
            .as_array()?
            .iter()
            .filter_map(Value::as_f64)
            .collect();
        (values.len() == n).then_some(values)
    };
    if let Some(m) = numbers("matrix", 16) {
        return m.try_into().unwrap();
    }
    let t = numbers("translation", 3).unwrap_or(vec![0., 0., 0.]);
    let q = numbers("rotation", 4).unwrap_or(vec![0., 0., 0., 1.]);
    let s = numbers("scale", 3).unwrap_or(vec![1., 1., 1.]);
    let (x, y, z, w) = (q[0], q[1], q[2], q[3]);
    [
        (1. - 2. * (y * y + z * z)) * s[0],
        (2. * (x * y + z * w)) * s[0],
        (2. * (x * z - y * w)) * s[0],
        0.,
        (2. * (x * y - z * w)) * s[1],
        (1. - 2. * (x * x + z * z)) * s[1],
        (2. * (y * z + x * w)) * s[1],
        0.,
        (2. * (x * z + y * w)) * s[2],
        (2. * (y * z - x * w)) * s[2],
        (1. - 2. * (x * x + y * y)) * s[2],
        0.,
        t[0],
        t[1],
        t[2],
        1.,
    ]
}

struct Skeleton {
    /// Joint children, in the order the GLB lists them.
    children: HashMap<usize, Vec<usize>>,
    /// World-space position of every node.
    position: HashMap<usize, [f64; 3]>,
    root: usize,
    /// Direction from hips to chest, and the character's left (facing +Z).
    up: [f64; 3],
    side: [f64; 3],
}

impl Skeleton {
    fn new(graph: &Value, joints: &[usize]) -> Result<Self> {
        let nodes = graph["nodes"].as_array().context("the GLB has no nodes")?;
        let mut parent = HashMap::new();
        for (index, node) in nodes.iter().enumerate() {
            for child in node["children"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
            {
                parent.insert(child as usize, index);
            }
        }
        let mut world: HashMap<usize, Matrix> = HashMap::new();
        for index in 0..nodes.len() {
            let mut chain = vec![index];
            while let Some(&up) = parent.get(chain.last().unwrap()) {
                if chain.len() > nodes.len() {
                    bail!("the node hierarchy has a cycle");
                }
                chain.push(up);
            }
            let matrix = chain.iter().rev().fold(IDENTITY, |acc, &node| {
                multiply(&acc, &local_matrix(&nodes[node]))
            });
            world.insert(index, matrix);
        }
        let in_skin: std::collections::HashSet<_> = joints.iter().copied().collect();
        let mut children: HashMap<usize, Vec<usize>> = HashMap::new();
        for &joint in joints {
            let list = nodes[joint]["children"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .map(|child| child as usize)
                .filter(|child| in_skin.contains(child))
                .collect();
            children.insert(joint, list);
        }
        let roots: Vec<_> = joints
            .iter()
            .copied()
            .filter(|joint| !parent.get(joint).is_some_and(|up| in_skin.contains(up)))
            .collect();
        let mut skeleton = Self {
            children,
            position: world
                .iter()
                .map(|(&i, m)| (i, [m[12], m[13], m[14]]))
                .collect(),
            root: *roots.first().context("the skin has no root joint")?,
            up: [0., 1., 0.],
            side: [1., 0., 0.],
        };
        skeleton.root = roots
            .iter()
            .copied()
            .max_by_key(|&root| skeleton.subtree(root).len())
            .unwrap();
        Ok(skeleton)
    }

    fn kids(&self, node: usize) -> &[usize] {
        self.children.get(&node).map_or(&[], Vec::as_slice)
    }

    fn subtree(&self, node: usize) -> Vec<usize> {
        let mut found = vec![node];
        let mut next = 0;
        while next < found.len() {
            found.extend_from_slice(self.kids(found[next]));
            next += 1;
        }
        found
    }

    fn along(&self, node: usize, axis: [f64; 3]) -> f64 {
        let p = self.position[&node];
        p[0] * axis[0] + p[1] * axis[1] + p[2] * axis[2]
    }

    /// Highest point of the subtree along the spine direction.
    fn top(&self, node: usize) -> f64 {
        self.subtree(node)
            .iter()
            .map(|&n| self.along(n, self.up))
            .fold(f64::MIN, f64::max)
    }

    /// How far the subtree reaches sideways from the given offset.
    fn reach(&self, node: usize, from: f64) -> f64 {
        self.subtree(node)
            .iter()
            .map(|&n| (self.along(n, self.side) - from).abs())
            .fold(0.0, f64::max)
    }

    /// The node, then its single child, and so on up to the first node that is not a link.
    fn chain(&self, start: usize) -> Vec<usize> {
        let mut chain = vec![start];
        while let [only] = self.kids(*chain.last().unwrap()) {
            chain.push(*only);
        }
        chain
    }

    fn x(&self, node: usize) -> f64 {
        self.along(node, self.side)
    }

    /// The first node on a single-child chain from `start` that branches into three or more.
    fn hub(&self, start: usize) -> Option<usize> {
        let mut node = start;
        for _ in 0..8 {
            match self.kids(node) {
                [only] => node = *only,
                kids if kids.len() >= 3 => return Some(node),
                _ => return None,
            }
        }
        None
    }
}

/// Returns the node names to set for the humanoid roles found in the skeleton.
fn roles(skeleton: &mut Skeleton) -> Result<Vec<(usize, String)>> {
    let mut names = Vec::new();

    let mut hips = skeleton.root;
    while skeleton.kids(hips).len() == 1 {
        hips = skeleton.kids(hips)[0];
    }
    // The spine is the branch that reaches the shoulders; legs are the other big branches.
    let mut branches = skeleton.kids(hips).to_vec();
    branches.sort_by_key(|&branch| std::cmp::Reverse(skeleton.subtree(branch).len()));
    let spine = *branches
        .iter()
        .find(|&&branch| skeleton.hub(branch).is_some())
        .context("no joint branches into neck and arms")?;
    let mut legs: Vec<usize> = branches
        .into_iter()
        .filter(|&branch| branch != spine)
        .collect();
    legs.truncate(2);
    names.push((hips, "Hips".to_owned()));
    names.push((spine, "Spine".to_owned()));

    let chest = skeleton
        .hub(spine)
        .context("the spine does not branch into neck and arms")?;
    let (a, b) = (skeleton.position[&hips], skeleton.position[&chest]);
    let up = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let length = up.iter().map(|v| v * v).sum::<f64>().sqrt();
    if length < 1e-9 {
        bail!("hips and chest are at the same place");
    }
    let up = up.map(|v| v / length);
    // Character facing +Z: left = up x forward.
    let mut side = [up[1], -up[0], 0.0];
    if side.iter().map(|v| v * v).sum::<f64>() < 1e-6 {
        side = [1., 0., 0.];
    }
    let side_length = side.iter().map(|v| v * v).sum::<f64>().sqrt();
    skeleton.up = up;
    skeleton.side = side.map(|v| v / side_length);

    // Limbs are best effort: Kimodo only needs the hips, spine and head.
    legs.sort_by(|a, b| skeleton.x(*b).total_cmp(&skeleton.x(*a)));
    for (leg, side) in legs.iter().zip(["Left", "Right"]) {
        for (joint, part) in skeleton
            .chain(*leg)
            .iter()
            .zip(["UpLeg", "LowerLeg", "Foot"])
        {
            names.push((*joint, format!("{side}{part}")));
        }
    }
    if chest != spine {
        names.push((chest, "Chest".to_owned()));
    }
    let hips_x = skeleton.x(hips);
    let mut upper = skeleton.kids(chest).to_vec();
    upper.sort_by(|a, b| skeleton.top(*b).total_cmp(&skeleton.top(*a)));
    let neck = upper[0];
    let mut arms = upper[1..].to_vec();
    arms.sort_by(|a, b| {
        skeleton
            .reach(*b, hips_x)
            .total_cmp(&skeleton.reach(*a, hips_x))
    });
    arms.truncate(2);

    let head_chain = skeleton.chain(neck);
    if head_chain.len() >= 2 {
        names.push((head_chain[0], "Neck".to_owned()));
        names.push((head_chain[1], "Head".to_owned()));
    } else {
        names.push((neck, "Head".to_owned()));
    }

    arms.sort_by(|a, b| skeleton.x(*b).total_cmp(&skeleton.x(*a)));
    for (arm, side) in arms.iter().zip(["Left", "Right"]) {
        let chain = skeleton.chain(*arm);
        let parts: &[&str] = if chain.len() >= 4 {
            &["Shoulder", "UpperArm", "Forearm", "Hand"]
        } else {
            &["UpperArm", "Forearm", "Hand"]
        };
        for (joint, part) in chain.iter().zip(parts) {
            names.push((*joint, format!("{side}{part}")));
        }
    }
    Ok(names)
}

/// Renames the skeleton's main bones. Returns `None` when the GLB has no skin or the
/// skeleton is not recognizable as a humanoid, in which case the file is left alone.
pub fn humanoid_names(glb: &[u8]) -> Result<Option<Vec<u8>>> {
    let length =
        u32::from_le_bytes(glb.get(12..16).context("missing GLB JSON")?.try_into()?) as usize;
    let mut graph: Value =
        serde_json::from_slice(glb.get(20..20 + length).context("invalid GLB JSON")?)?;
    let joints: Vec<usize> = graph["skins"][0]["joints"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_u64)
        .map(|joint| joint as usize)
        .collect();
    if joints.is_empty() {
        return Ok(None);
    }
    // Rigs that already name their hips and head need no help.
    let known: std::collections::HashSet<String> = joints
        .iter()
        .filter_map(|&joint| graph["nodes"][joint]["name"].as_str())
        .map(|name| {
            name.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
                .to_lowercase()
        })
        .collect();
    if ["hips", "hip", "pelvis"]
        .iter()
        .any(|name| known.contains(*name))
        && known.contains("head")
    {
        return Ok(None);
    }
    let mut skeleton = Skeleton::new(&graph, &joints)?;
    let names = match roles(&mut skeleton) {
        Ok(names) => names,
        Err(error) => {
            tracing::warn!("rig bones were not renamed: {error:#}");
            return Ok(None);
        }
    };
    let taken: std::collections::HashSet<_> = names.iter().map(|(node, _)| *node).collect();
    let nodes = graph["nodes"]
        .as_array_mut()
        .context("the GLB has no nodes")?;
    let wanted: std::collections::HashSet<_> = names.iter().map(|(_, name)| name.clone()).collect();
    for (index, node) in nodes.iter_mut().enumerate() {
        // Keep other nodes from sharing a standard name.
        if !taken.contains(&index)
            && node["name"]
                .as_str()
                .is_some_and(|name| wanted.contains(name))
        {
            node["name"] = json!(format!("{}_other", node["name"].as_str().unwrap()));
        }
    }
    for (index, name) in names {
        nodes[index]["name"] = json!(name);
    }

    let mut contents = serde_json::to_vec(&graph)?;
    contents.resize(contents.len().next_multiple_of(4), b' ');
    let remaining = &glb[20 + length..];
    let total = u32::try_from(20 + contents.len() + remaining.len())?;
    let mut output = Vec::with_capacity(total as usize);
    output.extend_from_slice(&glb[..8]);
    output.extend_from_slice(&total.to_le_bytes());
    output.extend_from_slice(&u32::try_from(contents.len())?.to_le_bytes());
    output.extend_from_slice(b"JSON");
    output.extend_from_slice(&contents);
    output.extend_from_slice(remaining);
    Ok(Some(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Adds a joint below `parent` at a local offset and returns its index.
    fn joint(nodes: &mut Vec<Value>, parent: Option<usize>, offset: [f64; 3]) -> usize {
        let index = nodes.len();
        nodes.push(json!({"name": format!("bone_{index}"), "translation": offset}));
        if let Some(parent) = parent {
            let list = nodes[parent]["children"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            nodes[parent]["children"] = json!([list, vec![json!(index)]].concat());
        }
        index
    }

    fn chain(nodes: &mut Vec<Value>, parent: usize, steps: &[[f64; 3]]) -> Vec<usize> {
        let mut last = parent;
        steps
            .iter()
            .map(|step| {
                last = joint(nodes, Some(last), *step);
                last
            })
            .collect()
    }

    fn glb(nodes: Vec<Value>, joints: Vec<usize>) -> Vec<u8> {
        let graph =
            json!({"asset": {"version": "2.0"}, "nodes": nodes, "skins": [{"joints": joints}]});
        let mut contents = serde_json::to_vec(&graph).unwrap();
        contents.resize(contents.len().next_multiple_of(4), b' ');
        let total = (20 + contents.len()) as u32;
        let mut out = b"glTF".to_vec();
        out.extend_from_slice(&2u32.to_le_bytes());
        out.extend_from_slice(&total.to_le_bytes());
        out.extend_from_slice(&(contents.len() as u32).to_le_bytes());
        out.extend_from_slice(b"JSON");
        out.extend_from_slice(&contents);
        out
    }

    fn names_of(bytes: &[u8]) -> HashMap<String, usize> {
        let length = u32::from_le_bytes(bytes[12..16].try_into().unwrap()) as usize;
        let graph: Value = serde_json::from_slice(&bytes[20..20 + length]).unwrap();
        graph["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .enumerate()
            .map(|(i, n)| (n["name"].as_str().unwrap().to_owned(), i))
            .collect()
    }

    #[test]
    fn names_a_shuffled_humanoid_skeleton() {
        let mut nodes = Vec::new();
        // Created in a scrambled order so the numbering says nothing about the roles.
        let hips = joint(&mut nodes, None, [0., 1., 0.]);
        let right_leg = chain(
            &mut nodes,
            hips,
            &[
                [-0.1, -0.1, 0.],
                [0., -0.4, 0.],
                [0., -0.4, 0.],
                [0., 0., 0.1],
            ],
        );
        let spine = chain(&mut nodes, hips, &[[0., 0.2, 0.], [0., 0.2, 0.]]);
        let left_leg = chain(
            &mut nodes,
            hips,
            &[
                [0.1, -0.1, 0.],
                [0., -0.4, 0.],
                [0., -0.4, 0.],
                [0., 0., 0.1],
            ],
        );
        let chest = *spine.last().unwrap();
        let left_arm = chain(
            &mut nodes,
            chest,
            &[[0.1, 0.1, 0.], [0.2, 0., 0.], [0.2, 0., 0.], [0.1, 0., 0.]],
        );
        let neck = chain(&mut nodes, chest, &[[0., 0.1, 0.], [0., 0.1, 0.]]);
        let right_arm = chain(
            &mut nodes,
            chest,
            &[
                [-0.1, 0.1, 0.],
                [-0.2, 0., 0.],
                [-0.2, 0., 0.],
                [-0.1, 0., 0.],
            ],
        );
        for finger in 0..4 {
            joint(
                &mut nodes,
                Some(left_arm[3]),
                [0.05, 0., finger as f64 * 0.01],
            );
            joint(
                &mut nodes,
                Some(right_arm[3]),
                [-0.05, 0., finger as f64 * 0.01],
            );
        }
        let joints = (0..nodes.len()).collect();
        let renamed = humanoid_names(&glb(nodes, joints)).unwrap().unwrap();
        let names = names_of(&renamed);
        assert_eq!(names["Hips"], hips);
        assert_eq!(names["Spine"], spine[0]);
        assert_eq!(names["Chest"], chest);
        assert_eq!(names["Neck"], neck[0]);
        assert_eq!(names["Head"], neck[1]);
        assert_eq!(names["LeftUpLeg"], left_leg[0]);
        assert_eq!(names["LeftFoot"], left_leg[2]);
        assert_eq!(names["RightUpLeg"], right_leg[0]);
        assert_eq!(names["RightFoot"], right_leg[2]);
        assert_eq!(names["LeftShoulder"], left_arm[0]);
        assert_eq!(names["LeftUpperArm"], left_arm[1]);
        assert_eq!(names["LeftHand"], left_arm[3]);
        assert_eq!(names["RightForearm"], right_arm[2]);
    }

    #[test]
    fn leaves_other_skeletons_alone() {
        let mut nodes = Vec::new();
        let root = joint(&mut nodes, None, [0., 0., 0.]);
        chain(&mut nodes, root, &[[0., 1., 0.], [0., 1., 0.]]);
        let joints = (0..nodes.len()).collect();
        assert!(humanoid_names(&glb(nodes, joints)).unwrap().is_none());
    }
}

#[cfg(test)]
mod real_rigs {
    /// Set RIG_DIR to a folder of rigged GLBs to see how they are named.
    #[test]
    fn real_rigs_are_named() {
        let Ok(dir) = std::env::var("RIG_DIR") else {
            return;
        };
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let bytes = std::fs::read(&path).unwrap();
            let Some(renamed) = super::humanoid_names(&bytes).unwrap() else {
                println!("{} -> UNCHANGED", path.display());
                continue;
            };
            let length = u32::from_le_bytes(renamed[12..16].try_into().unwrap()) as usize;
            let graph: serde_json::Value =
                serde_json::from_slice(&renamed[20..20 + length]).unwrap();
            let joints: Vec<usize> = graph["skins"][0]["joints"]
                .as_array()
                .unwrap()
                .iter()
                .map(|j| j.as_u64().unwrap() as usize)
                .collect();
            let skeleton = super::Skeleton::new(&graph, &joints).unwrap();
            let at = |name: &str| {
                joints
                    .iter()
                    .find(|&&j| graph["nodes"][j]["name"] == name)
                    .map(|j| skeleton.position[j].map(|v| (v * 100.0).round() / 100.0))
            };
            println!(
                "{} -> renamed hips {:?} head {:?} lhand {:?} rhand {:?} lfoot {:?}",
                path.file_name().unwrap().to_string_lossy(),
                at("Hips"),
                at("Head"),
                at("LeftHand"),
                at("RightHand"),
                at("LeftFoot"),
            );
        }
    }
}
