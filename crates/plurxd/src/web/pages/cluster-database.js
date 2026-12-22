"use strict";
// ---- the replicated database ---------------------------------------------
// The store is the other half of this screen. Nothing here is a new
// measurement: the ledger's rows come from `cluster.replication` and this
// node's own row of the direct status, and the arithmetic that turns them into
// sentences lives in cluster-panel.js. This is the card they are painted into:
// the facts read first run across it, and the Raft and storage numbers are one
// row down, which opens by itself when the WAL or a snapshot reports a fault.
function clusterDatabasePanel(cluster,replication,ops){
  const health=PlurxClusterPanel.clusterDatabaseHealth(replication);
  if(replication&&replication.backend==="sqlite")
    return `<section class="card system-card system-compact" id="cluster-database"><div class="system-flatrow"><h2>Replicated database</h2><span class="system-small muted">SQLite · ${esc(health.label.toLowerCase())}, nothing to replicate</span></div></section>`;
  const rows=PlurxClusterPanel.clusterDatabaseRows(clenv(),cluster,replication,ops);
  const stat=([label,value,numeric,id])=>`<div class="system-stat"><dt>${esc(label)}</dt><dd${numeric?' class="num"':""}${
    id?` id="${esc(id)}"`:""}>${value}</dd></div>`;
  const explanation=rows.find(row=>row[0]==="Watch state");
  const facts=["Leader · term","Behind by","Last converged","Database size","Voters","Reading age"]
    .map(label=>rows.find(row=>row[0]===label)).filter(Boolean);
  const detail=rows.filter(row=>row!==explanation&&!facts.includes(row));
  const storage=PlurxClusterPanel.clusterDatabaseStorage(cluster,ops);
  return `<section class="card system-card" id="cluster-database"><div class="system-heading"><h2>Replicated database</h2><span class="system-small ${
      health.tone==="good"?"system-good":health.tone==="warn"?"system-warn":"muted"}">${esc(health.label)}</span></div>
    ${explanation?`<div class="system-attention" role="status">${explanation[1]}</div>`:""}
    <dl class="system-stats">${facts.map(stat).join("")}</dl>
    <div class="system-resource-rows">${clusterRow({id:"cluster-database-details",title:"Raft and storage details",signature:storage.fault,
      side:`<span class="system-state ${storage.tone==="bad"?"system-bad":storage.tone==="warn"?"system-warn":"muted"}">${esc(storage.label)}</span>`,
      detail:`<dl class="system-stats">${detail.map(stat).join("")}</dl>`})}</div></section>`;
}
