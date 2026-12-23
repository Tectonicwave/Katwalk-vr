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

PreserveUiWhileMuted ==
  /\ muted
  /\ UNCHANGED vars

BeginCalibration ==
  /\ ~muted
  /\ muted' = TRUE
  /\ UNCHANGED <<hmd, uiPending, filePending, recenterSeq>>

EndCalibration ==
  /\ muted
  /\ muted' = FALSE
  /\ UNCHANGED <<hmd, uiPending, filePending, recenterSeq>>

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

Next == ApplyUi \/ ApplyFile \/ MutedRequestIgnored \/ PreserveUiWhileMuted \/ PreserveFileWithoutHmd \/ BeginCalibration \/ EndCalibration

MutedSuppresses == [][(muted => recenterSeq' = recenterSeq) /\ (~hmd => filePending' = filePending)]_vars
Invariant == recenterSeq <= 2

Spec == Init /\ [][Next]_vars
====
