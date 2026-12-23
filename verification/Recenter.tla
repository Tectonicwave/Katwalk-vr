---- MODULE Recenter ----
EXTENDS Naturals, TLC

VARIABLES muted, hmd, uiPending, posePending, recenterSeq

vars == <<muted, hmd, uiPending, posePending, recenterSeq>>

Init ==
  /\ muted \in BOOLEAN
  /\ hmd \in BOOLEAN
  /\ uiPending \in BOOLEAN
  /\ posePending \in BOOLEAN
  /\ recenterSeq = 0

PreserveUiWhileMuted ==
  /\ muted
  /\ UNCHANGED vars

BeginCalibration ==
  /\ ~muted
  /\ muted' = TRUE
  /\ UNCHANGED <<hmd, uiPending, posePending, recenterSeq>>

EndCalibration ==
  /\ muted
  /\ muted' = FALSE
  /\ UNCHANGED <<hmd, uiPending, posePending, recenterSeq>>

\* A pose recenter increase is only consumed when it can be applied.
PreservePoseWithoutHmd ==
  /\ ~hmd
  /\ UNCHANGED vars

ApplyUi ==
  /\ ~muted
  /\ uiPending
  /\ muted' = muted
  /\ hmd' = hmd
  /\ uiPending' = FALSE
  /\ posePending' = posePending
  /\ recenterSeq' = recenterSeq + 1

ApplyPose ==
  /\ ~muted
  /\ hmd
  /\ posePending
  /\ muted' = FALSE
  /\ hmd' = TRUE
  /\ uiPending' = uiPending
  /\ posePending' = FALSE
  /\ recenterSeq' = recenterSeq + 1

MutedRequestIgnored ==
  /\ muted
  /\ UNCHANGED vars

Next == ApplyUi \/ ApplyPose \/ MutedRequestIgnored \/ PreserveUiWhileMuted \/ PreservePoseWithoutHmd \/ BeginCalibration \/ EndCalibration

MutedSuppresses == [][(muted => recenterSeq' = recenterSeq) /\ (~hmd => posePending' = posePending)]_vars
Invariant == recenterSeq <= 2

Spec == Init /\ [][Next]_vars
====
