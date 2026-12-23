---- MODULE FitnessObserver ----
EXTENDS Naturals, TLC

\* score is shifted by +5: 0 represents -5, 6 represents 0, 11 represents 6.
VARIABLES score, grounded, armed, stationary, landing,
          hasPoint, pEpoch, pReady, pMoving, pFresh, pCount, activeSum, fault

vars == <<score, grounded, armed, stationary, landing,
          hasPoint, pEpoch, pReady, pMoving, pFresh, pCount, activeSum, fault>>

Init ==
  /\ score = 6
  /\ grounded = FALSE
  /\ armed = FALSE
  /\ stationary = FALSE
  /\ landing = FALSE
  /\ hasPoint = FALSE
  /\ pEpoch = 0
  /\ pReady = FALSE
  /\ pMoving = FALSE
  /\ pFresh = 0
  /\ pCount = 0
  /\ activeSum = 0
  /\ fault = FALSE

ResetShoe ==
  /\ ~fault
  /\ score' = 6
  /\ grounded' = FALSE
  /\ armed' = FALSE
  /\ stationary' = FALSE
  /\ landing' = FALSE
  /\ UNCHANGED <<hasPoint, pEpoch, pReady, pMoving, pFresh, pCount, activeSum, fault>>

GoodObserve(stationaryNext) ==
  /\ ~fault
  /\ score' = IF score = 0 THEN 0 ELSE score - 1
  /\ grounded' = (score' < 6)
  /\ stationary' = stationaryNext
  /\ landing' = grounded' /\ ~grounded /\ armed
  /\ armed' = IF grounded' THEN FALSE ELSE (IF stationaryNext THEN TRUE ELSE armed)
  /\ UNCHANGED <<hasPoint, pEpoch, pReady, pMoving, pFresh, pCount, activeSum, fault>>

BadObserve(stationaryNext) ==
  /\ ~fault
  /\ score' = IF score = 11 THEN 11 ELSE score + 1
  /\ grounded' = (score' < 6)
  /\ stationary' = stationaryNext
  /\ landing' = FALSE
  /\ armed' = IF grounded' THEN FALSE ELSE (IF stationaryNext THEN TRUE ELSE armed)
  /\ UNCHANGED <<hasPoint, pEpoch, pReady, pMoving, pFresh, pCount, activeSum, fault>>

ClearLanding ==
  /\ ~fault
  /\ landing' = FALSE
  /\ UNCHANGED <<score, grounded, armed, stationary,
                 hasPoint, pEpoch, pReady, pMoving, pFresh, pCount, activeSum, fault>>

ObserveFirst(epoch, ready, moving, fresh, count) ==
  /\ ~fault /\ ~hasPoint
  /\ hasPoint' = TRUE
  /\ pEpoch' = epoch
  /\ pReady' = ready
  /\ pMoving' = moving
  /\ pFresh' = fresh
  /\ pCount' = count
  /\ landing' = FALSE
  /\ UNCHANGED <<score, grounded, armed, stationary, activeSum, fault>>

ObserveSame(count) ==
  /\ ~fault /\ hasPoint /\ pCount + count <= 2
  /\ pCount' = pCount + count
  /\ landing' = FALSE
  /\ UNCHANGED <<score, grounded, armed, stationary,
                 hasPoint, pEpoch, pReady, pMoving, pFresh, activeSum, fault>>

ObserveNext(gap, ready, moving, fresh, count) ==
  /\ ~fault /\ hasPoint /\ gap >= 1 /\ pEpoch + gap <= 4
  /\ pEpoch' = pEpoch + gap
  /\ pReady' = ready
  /\ pMoving' = moving
  /\ pFresh' = fresh
  /\ pCount' = count
  /\ activeSum' = activeSum +
        (IF pReady /\ ready /\ pMoving /\ moving /\ gap <= pFresh /\ gap <= fresh
         THEN gap ELSE 0)
  /\ landing' = FALSE
  /\ UNCHANGED <<score, grounded, armed, stationary, hasPoint, fault>>

ObserveBackwards ==
  /\ ~fault /\ hasPoint /\ pEpoch > 0
  /\ hasPoint' = FALSE
  /\ pEpoch' = pEpoch - 1
  /\ fault' = TRUE
  /\ landing' = FALSE
  /\ UNCHANGED <<score, grounded, armed, stationary,
                 pReady, pMoving, pFresh, pCount, activeSum>>

FaultStutter ==
  /\ fault
  /\ UNCHANGED vars

Good == \E gs \in BOOLEAN : GoodObserve(gs)
Bad == \E bs \in BOOLEAN : BadObserve(bs)
First ==
  \E fe \in 0..4 : \E fr \in BOOLEAN : \E fm \in BOOLEAN :
  \E ff \in 0..3 : \E fc \in 0..1 : ObserveFirst(fe, fr, fm, ff, fc)
Same == \E sc \in 0..1 : ObserveSame(sc)
NextPoint ==
  \E ng \in 1..3 : \E nr \in BOOLEAN : \E nm \in BOOLEAN :
  \E nf \in 0..3 : \E nc \in 0..1 : ObserveNext(ng, nr, nm, nf, nc)

Next == ResetShoe \/ ClearLanding \/ Good \/ Bad \/ First \/ Same
        \/ NextPoint \/ ObserveBackwards \/ FaultStutter

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ WF_vars(Bad) /\ WF_vars(NextPoint)
ActiveBounded == activeSum <= 4

GroundedByScore == grounded <=> (score < 6)
ScoreBounded == score <= 11
LandingNeedsArmed ==
  [][(~landing /\ landing') => (~grounded /\ grounded' /\ armed)]_vars
FaultLatched == [][fault => fault']_vars
BackwardsLatchesFault ==
  [][(hasPoint /\ ~fault /\ pEpoch' < pEpoch) => fault']_vars
FaultStopsTracking ==
  [][fault => UNCHANGED <<hasPoint, pEpoch, pReady, pMoving, pFresh, pCount, activeSum>>]_vars
ActiveOnlyContinuous ==
  [][activeSum' > activeSum =>
       (hasPoint /\ pReady /\ pReady' /\ pMoving /\ pMoving' /\
        pEpoch' > pEpoch /\
        pEpoch' - pEpoch <= pFresh /\
        pEpoch' - pEpoch <= pFresh')]_vars
LandingEventClears == landing ~> ~landing

====
