interface WakeParticipant {
  participant_id: string;
  client_kind: string;
  manifest: { capabilities?: string[] };
}

export function stalledSessionJob(
  participant: WakeParticipant,
  leaseActive: boolean,
  jobs: Readonly<Record<string, string>>,
): string | undefined {
  if (participant.client_kind !== "mascot" || !leaseActive
    || !participant.manifest.capabilities?.includes("wake_session")) {
    return undefined;
  }
  return jobs[participant.participant_id];
}
