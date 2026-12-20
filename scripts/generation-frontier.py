#!/usr/bin/env python3
"""Model validated child-before-parent history pages over real Git DAGs."""
import argparse
import hashlib
import heapq
import json
import os
import subprocess


def git(repo, *args):
    return subprocess.check_output(
        ["git", "-C", repo, *args], text=True,
        env={**os.environ, "GIT_NO_REPLACE_OBJECTS": "1"},
    )


def parse(rows):
    nodes = {}
    for row in rows.splitlines():
        id_, *parents = row.split()
        if id_ in nodes:
            raise ValueError("repeated commit")
        nodes[id_] = tuple(dict.fromkeys(parents))
    if not nodes or any(p not in nodes for ps in nodes.values() for p in ps):
        raise ValueError("incomplete history")
    return nodes


def page(nodes, anchor, rank, limit):
    reads = 0
    pending = [(-rank[anchor], anchor)]
    enqueued = {anchor}
    result = []
    while pending and len(result) < limit:
        _, item = heapq.heappop(pending)
        result.append(item)
        reads += 1
        for parent in nodes[item]:
            if parent not in enqueued:
                enqueued.add(parent)
                heapq.heappush(pending, (-rank[parent], parent))
    return result, reads


def validate_order(nodes, ordered):
    if set(ordered) != set(nodes) or len(ordered) != len(nodes):
        raise ValueError("incomplete traversal")
    positions = {node: i for i, node in enumerate(ordered)}
    if not all(positions[child] < positions[p] for child, parents in nodes.items() for p in parents):
        raise ValueError("parent before child")


def measure(label, repo):
    if git(repo, "rev-parse", "--is-shallow-repository").strip() != "false":
        raise ValueError("this model needs complete history")
    anchor = git(repo, "rev-parse", "HEAD").strip()
    raw = git(repo, "rev-list", "--topo-order", "--parents", anchor)
    dag = parse(raw)
    ranks = {}
    for child, parents in reversed(list(dag.items())):
        ranks[child] = 1 + max((ranks[p] for p in parents), default=0)
    candidate, _ = page(dag, anchor, ranks, len(dag))
    validate_order(dag, candidate)
    validate_order(dag, list(dag))
    for count in range(1, 1 + 4):
        limit = min(10**(count - 1), len(dag))
        front, reads = page(dag, anchor, ranks, limit)
        assert front == candidate[:limit]
        print(json.dumps({
            "repository": label, "anchor": anchor, "commits": len(dag),
            "deduplicated_edges": sum(map(len, dag.values())),
            "limit": limit, "full_kahn_commit_adjacencies": len(dag),
            "exact_prebuilt_rank_frontier_adjacencies": reads,
            "verified_index_build_commit_adjacencies": len(dag),
            "same_order_as_git": front == list(dag)[:limit],
            "same_exact_full_commit_set": True,
            "candidate_prefix_sha256": hashlib.sha256(("\n".join(front)+"\n").encode()).hexdigest(),
        }, sort_keys=True))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("repository", nargs="+", help="LABEL=PATH")
    for value in parser.parse_args().repository:
        label, repo = value.split("=", 1)
        measure(label, repo)


if __name__ == "__main__":
    main()
