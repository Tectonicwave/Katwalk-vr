---- MODULE CalibrationLifecycle ----
EXTENDS Naturals, TLC

VARIABLES phase, muted, outputNeutral, fault, samplesOk, baselineMatches

vars == <<phase, muted, outputNeutral, fault, samplesOk, baselineMatches>>

Phases == {"idle", "recording", "reviewing", "ready", "rejected", "cancelled", "applied"}

Init ==
  /\ phase = "idle"
  /\ muted = FALSE
  /\ outputNeutral \in BOOLEAN
  /\ fault = FALSE
  /\ samplesOk = FALSE
  /\ baselineMatches = TRUE

\* Starting a capture does not write settings. The next motion sample mutes output.
Begin ==
  /\ phase = "idle"
  /\ phase' = "recording"
  /\ fault' = FALSE
  /\ samplesOk' = FALSE
  /\ baselineMatches' = TRUE
  /\ UNCHANGED <<muted, outputNeutral>>

\* process_motion observes the active capture, suppresses output and swallows recenter.
ObserveMotion ==
  /\ phase \in Phases
  /\ IF phase = "recording"
     THEN muted' = TRUE /\ outputNeutral' = TRUE
     ELSE muted' = FALSE /\ outputNeutral' \in BOOLEAN
  /\ UNCHANGED <<phase, fault, samplesOk, baselineMatches>>

CollectValid ==
  /\ phase = "recording"
  /\ samplesOk' = TRUE
  /\ UNCHANGED <<phase, muted, outputNeutral, fault, baselineMatches>>

Invalidate ==
  /\ phase = "recording"
  /\ fault' = TRUE
  /\ UNCHANGED <<phase, muted, outputNeutral, samplesOk, baselineMatches>>

Cancel ==
  /\ phase = "recording"
  /\ phase' = "cancelled"
  /\ fault' = TRUE
  /\ UNCHANGED <<muted, outputNeutral, samplesOk, baselineMatches>>

BaselineChange ==
  /\ phase \in {"idle", "recording", "reviewing", "ready"}
  /\ baselineMatches' = FALSE
  /\ UNCHANGED <<phase, muted, outputNeutral, fault, samplesOk>>

\* UI takes the run out of Capture; muted stays latched until the next motion sample.
TakeRun ==
  /\ phase = "recording"
  /\ phase' = "reviewing"
  /\ UNCHANGED <<muted, outputNeutral, fault, samplesOk, baselineMatches>>

EvaluateFit ==
  /\ phase = "reviewing"
  /\ IF fault \/ ~samplesOk
     THEN phase' = "rejected"
     ELSE phase' = "ready"
  /\ UNCHANGED <<muted, outputNeutral, fault, samplesOk, baselineMatches>>

ApplySettings ==
  /\ phase = "ready" /\ ~fault /\ samplesOk /\ baselineMatches
  /\ phase' = "applied"
  /\ UNCHANGED <<muted, outputNeutral, fault, samplesOk, baselineMatches>>

RejectStale ==
  /\ phase = "ready" /\ ~baselineMatches
  /\ phase' = "rejected"
  /\ UNCHANGED <<muted, outputNeutral, fault, samplesOk, baselineMatches>>

Reset ==
  /\ phase \in {"rejected", "cancelled", "applied"}
  /\ phase' = "idle"
  /\ UNCHANGED <<muted, outputNeutral, fault, samplesOk, baselineMatches>>

Next == Begin \/ ObserveMotion \/ CollectValid \/ Invalidate \/ Cancel \/ BaselineChange
        \/ TakeRun \/ EvaluateFit \/ ApplySettings \/ RejectStale \/ Reset

Spec == Init /\ [][Next]_vars

\* While a calibration observation is muted, movement output must be neutral.
NeutralWhileMuted == muted => outputNeutral
\* Only a fault-free capture with enough valid samples and an unchanged baseline is applied.
AppliedOnlyFromValidCapture ==
  phase = "applied" => (~fault /\ samplesOk /\ baselineMatches)
\* A faulted capture can never reach applied without restarting.
FaultLatchedDuringCapture ==
  [][(phase /= "idle" /\ phase' = phase /\ fault) => fault']_vars

====
