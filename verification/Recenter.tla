---- MODULE Recenter ----
EXTENDS Naturals, TLC

VARIABLES muted, hmd, uiPending, filePending, recenterSeq

vars == <<muted, hmd, uiPending, filePending, recenterSeq>>

Init ==
  /\ muted \in BOOLEAN
  /\ hmd \in BOOLEAN
  /\ uiPending \in BOOLEAN
  /\ filePending \in BOOLEAN
  /\ recenterSeq = 0

\* A user-level recenter is preserved while calibration mutes output.
PreserveUiWhileMuted ==
  /\ muted
  /\ UNCHANGED vars

\* A file notification is only consumed when it can be applied.
PreserveFileWithoutHmd ==
  /\ ~hmd
  /\ UNCHANGED vars

ApplyUi ==
  /\ ~muted
  /\ uiPending
  /\ muted' = muted
  /\ hmd' = hmd
  /\ uiPending' = FALSE
  /\ filePending' = filePending
  /\ recenterSeq' = recenterSeq + 1

ApplyFile ==
  /\ ~muted
  /\ hmd
  /\ filePending
  /\ muted' = FALSE
  /\ hmd' = TRUE
  /\ uiPending' = uiPending
  /\ filePending' = FALSE
  /\ recenterSeq' = recenterSeq + 1

MutedRequestIgnored ==
  /\ muted
  /\ UNCHANGED vars

Next == ApplyUi \/ ApplyFile \/ MutedRequestIgnored \/ PreserveUiWhileMuted \/ PreserveFileWithoutHmd

\* Muting suppresses every recenter path; consumed requests always increment.
Invariant == (muted => recenterSeq = 0) /\ (recenterSeq > 0 => (uiPending = FALSE \/ filePending = FALSE))

Spec == Init /\ [][Next]_vars
====
