#!/usr/bin/env node
// Offline inventory of Provider surfaces x incoming client protocols.
// No credentials, network calls, usage samples or changes to the contract.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { resolve } from "node:path";
import { auditAll, providerSurfaces } from "../audit/audit-provider-client-compatibility.mjs";

export function compatibilityMatrix() {
  const { compatibility } = auditAll();
  const { apps, clients } = JSON.parse(
    readFileSync(new URL("../../assets/contract/agent-client-protocols.json", import.meta.url)),
  );
  return providerSurfaces().flatMap(({ familyId, app, profileId }) =>
    Object.entries(clients).flatMap(([client, protocols]) =>
      protocols
        .filter((p) => apps[p] === app)
        .map((protocol) => {
          const evidence = compatibility.entries
            .filter((e) => e.familyId === familyId && e.surface === app && e.client === client && e.protocol === protocol)
            .map(({ clientVersion, status, verificationLevel, verifiedAt, site, minClientVersion, capabilities, tests }) => ({
              clientVersion,
              status,
              verificationLevel,
              verifiedAt,
              site,
              minClientVersion,
              capabilities,
              tests,
            }));
          return { familyId, app, profileId, client, protocol, evidence };
        }),
    ),
  );
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const families = process.argv.slice(2).filter((item) => !item.startsWith("--"));
  const matrix = compatibilityMatrix();
  for (const id of families)
    assert(
      matrix.some((row) => row.familyId === id),
      `Unknown or inactive family: ${id}`,
    );
  const rows = matrix.filter((row) => !families.length || families.includes(row.familyId));
  if (process.argv.includes("--json")) {
    console.log(JSON.stringify(rows, null, 2));
  } else if (process.argv.includes("--test-names")) {
    console.log([...new Set(rows.flatMap((row) => row.evidence.flatMap((e) => e.tests)))].sort().join("\n"));
  } else {
    const reviewed = rows.filter((row) => row.evidence.length);
    console.log(
      `${new Set(rows.map((r) => r.familyId)).size} families, ${new Set(rows.map((r) => r.profileId)).size} surfaces, ${reviewed.length}/${rows.length} combinations with evidence`,
    );
    for (const row of rows) {
      const evidence = row.evidence.map((e) =>
        [
          e.clientVersion,
          e.status,
          e.verificationLevel,
          e.site,
          e.minClientVersion && "Client>=" + e.minClientVersion,
          e.verifiedAt,
        ]
          .filter(Boolean)
          .join(" "),
      );
      console.log([row.familyId, row.app, row.protocol, row.client, evidence.join(" | ") || "unverified"].join("\t"));
    }
  }
}
