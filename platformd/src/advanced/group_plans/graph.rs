//! Group plan row mapping and dependency graph construction.

use super::*;

pub(crate) fn plan_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "groupId": row.try_get::<String, _>("group_id").unwrap_or_default(),
        "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
        "title": row.try_get::<String, _>("title").unwrap_or_default(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "maxConcurrent": row.try_get::<i64, _>("max_concurrent").unwrap_or(0),
        "timeoutSeconds": row.try_get::<i64, _>("timeout_seconds").unwrap_or(0),
        "deadlineAt": row.try_get::<Option<String>, _>("deadline_at").ok().flatten(),
        "error": row.try_get::<Option<String>, _>("error").ok().flatten(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

pub(crate) fn group_task_from_row(row: &sqlx::sqlite::SqliteRow) -> Value {
    let deps: Value = row
        .try_get::<String, _>("depends_on")
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_else(|| json!([]));
    json!({
        "id": row.try_get::<String, _>("id").unwrap_or_default(),
        "planId": row.try_get::<String, _>("plan_id").unwrap_or_default(),
        "groupId": row.try_get::<String, _>("group_id").unwrap_or_default(),
        "title": row.try_get::<String, _>("title").unwrap_or_default(),
        "instruction": row.try_get::<String, _>("instruction").unwrap_or_default(),
        "assigneeBotId": row.try_get::<Option<String>, _>("assignee_bot_id").ok().flatten(),
        "status": row.try_get::<String, _>("status").unwrap_or_default(),
        "dependsOn": deps,
        "sessionId": row.try_get::<Option<String>, _>("session_id").ok().flatten(),
        "runId": row.try_get::<Option<String>, _>("run_id").ok().flatten(),
        "result": row.try_get::<Option<String>, _>("result").ok().flatten(),
        "error": row.try_get::<Option<String>, _>("error").ok().flatten(),
        "createdAt": row.try_get::<String, _>("created_at").unwrap_or_default(),
        "updatedAt": row.try_get::<String, _>("updated_at").unwrap_or_default(),
    })
}

pub(crate) fn build_dependency_graph(tasks: &[Value]) -> Value {
    let ids: HashSet<String> = tasks
        .iter()
        .filter_map(|task| task.get("id").and_then(Value::as_str).map(str::to_string))
        .collect();
    let mut order: Vec<String> = Vec::new();
    let mut depends_existing: HashMap<String, Vec<String>> = HashMap::new();
    let mut missing_map: HashMap<String, Vec<String>> = HashMap::new();
    let mut indegree: HashMap<String, usize> = HashMap::new();
    let mut dependents: HashMap<String, Vec<String>> = HashMap::new();
    for task in tasks {
        let Some(id) = task.get("id").and_then(Value::as_str) else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        order.push(id.to_string());
        let raw_deps = task
            .get("dependsOn")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut existing = Vec::new();
        let mut missing = Vec::new();
        for dep in raw_deps {
            let Some(dep_id) = dep.as_str() else {
                continue;
            };
            if dep_id.is_empty() {
                continue;
            }
            if ids.contains(dep_id) {
                if !existing.iter().any(|entry: &String| entry == dep_id) {
                    existing.push(dep_id.to_string());
                }
            } else if !missing.iter().any(|entry: &String| entry == dep_id) {
                missing.push(dep_id.to_string());
            }
        }
        for dep in &existing {
            dependents
                .entry(dep.clone())
                .or_default()
                .push(id.to_string());
        }
        indegree.insert(id.to_string(), existing.len());
        depends_existing.insert(id.to_string(), existing);
        missing_map.insert(id.to_string(), missing);
    }
    let mut layer_of: HashMap<String, usize> = HashMap::new();
    let mut queue: Vec<String> = order
        .iter()
        .filter(|id| indegree.get(*id).copied().unwrap_or(0) == 0)
        .cloned()
        .collect();
    let mut processed: HashSet<String> = HashSet::new();
    let mut queue_index = 0usize;
    while queue_index < queue.len() {
        let id = queue[queue_index].clone();
        queue_index += 1;
        if !processed.insert(id.clone()) {
            continue;
        }
        let current_layer = layer_of.get(&id).copied().unwrap_or(0);
        layer_of.entry(id.clone()).or_insert(current_layer);
        if let Some(children) = dependents.get(&id).cloned() {
            for child in children {
                let next_layer = current_layer + 1;
                layer_of
                    .entry(child.clone())
                    .and_modify(|layer| *layer = (*layer).max(next_layer))
                    .or_insert(next_layer);
                if let Some(count) = indegree.get_mut(&child) {
                    *count = count.saturating_sub(1);
                    if *count == 0 {
                        queue.push(child.clone());
                    }
                }
            }
        }
    }
    let cyclic_layer = layer_of
        .values()
        .copied()
        .max()
        .map(|max| max + 1)
        .unwrap_or(0);
    let mut cyclic_nodes: HashSet<String> = HashSet::new();
    for id in &order {
        if processed.contains(id) {
            continue;
        }
        cyclic_nodes.insert(id.clone());
        layer_of.insert(id.clone(), cyclic_layer);
    }
    let max_layer = layer_of.values().copied().max().unwrap_or(0);
    let mut layers: Vec<Vec<String>> = if order.is_empty() {
        Vec::new()
    } else {
        vec![Vec::new(); max_layer + 1]
    };
    for id in &order {
        if let Some(layer) = layer_of.get(id).copied() {
            if let Some(bucket) = layers.get_mut(layer) {
                bucket.push(id.clone());
            }
        }
    }
    let mut nodes = Vec::new();
    for task in tasks {
        let id = task
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        let missing = missing_map.get(&id).cloned().unwrap_or_default();
        nodes.push(json!({
            "id": id,
            "title": task.get("title").and_then(Value::as_str).unwrap_or(""),
            "status": task.get("status").and_then(Value::as_str).unwrap_or("pending"),
            "assigneeBotId": task.get("assigneeBotId").cloned().unwrap_or(Value::Null),
            "runId": task.get("runId").cloned().unwrap_or(Value::Null),
            "dependsOn": depends_existing.get(&id).cloned().unwrap_or_default(),
            "missingDependencies": missing,
            "layer": layer_of.get(&id).copied().unwrap_or(0),
            "inCycle": cyclic_nodes.contains(&id),
        }));
    }
    let mut edges = Vec::new();
    for task in tasks {
        let id = task
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        if id.is_empty() {
            continue;
        }
        for dep in depends_existing.get(&id).cloned().unwrap_or_default() {
            edges.push(json!({"from": dep, "to": id}));
        }
    }
    let has_missing_dependencies = missing_map.values().any(|missing| !missing.is_empty());
    json!({
        "nodes": nodes,
        "edges": edges,
        "layers": layers,
        "hasCycle": !cyclic_nodes.is_empty(),
        "hasMissingDependencies": has_missing_dependencies,
    })
}
