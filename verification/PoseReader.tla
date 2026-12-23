---- MODULE PoseReader ----
EXTENDS Naturals, TLC

NO_RETRY == 99

VARIABLES now, connection, retryAt, lastSeq, yawFresh, identityMatches

vars == <<now, connection, retryAt, lastSeq, yawFresh, identityMatches>>

Init ==
  /\ now = 0
  /\ connection = "closed"
  /\ retryAt = NO_RETRY
  /\ lastSeq = 0
  /\ yawFresh = FALSE
  /\ identityMatches = TRUE

Tick ==
  /\ now' = now + 1
  /\ UNCHANGED <<connection, retryAt, lastSeq, yawFresh, identityMatches>>

OpenFail ==
  /\ connection \in {"closed", "waiting"}
  /\ retryAt = NO_RETRY \/ now >= retryAt
  /\ connection' = "waiting"
  /\ retryAt' = now + 2
  /\ lastSeq' = 0
  /\ yawFresh' = FALSE
  /\ now' = now
  /\ UNCHANGED <<identityMatches>>

OpenSuccess ==
  /\ connection \in {"closed", "waiting"}
  /\ retryAt = NO_RETRY \/ now >= retryAt
  /\ connection' = "open"
  /\ retryAt' = NO_RETRY
  /\ yawFresh' = FALSE
  /\ now' = now
  /\ UNCHANGED <<lastSeq, identityMatches>>

ClosedPoll ==
  /\ connection = "closed"
  /\ yawFresh' = FALSE
  /\ now' = now
  /\ UNCHANGED <<connection, retryAt, lastSeq, identityMatches>>

WaitingPoll ==
  /\ connection = "waiting"
  /\ now < retryAt
  /\ yawFresh' = FALSE
  /\ now' = now
  /\ UNCHANGED <<connection, retryAt, lastSeq, identityMatches>>

IdentityCheck ==
  /\ connection = "open"
  /\ identityMatches' \in BOOLEAN
  /\ yawFresh' = FALSE
  /\ now' = now
  /\ UNCHANGED <<connection, retryAt, lastSeq>>

IdentityMismatch ==
  /\ connection = "open"
  /\ identityMatches = FALSE
  /\ connection' = "closed"
  /\ retryAt' = NO_RETRY
  /\ yawFresh' = FALSE
  /\ now' = now
  /\ UNCHANGED <<lastSeq, identityMatches>>

ReadFailure ==
  /\ connection = "open"
  /\ connection' = "waiting"
  /\ retryAt' = now + 2
  /\ lastSeq' = 0
  /\ yawFresh' = FALSE
  /\ now' = now
  /\ UNCHANGED <<identityMatches>>

TornRead ==
  /\ connection = "open"
  /\ yawFresh' = FALSE
  /\ now' = now
  /\ UNCHANGED <<connection, retryAt, lastSeq, identityMatches>>

ObserveChanging ==
  /\ connection = "open"
  /\ lastSeq' = IF lastSeq = 0 THEN 1 ELSE lastSeq + 1
  /\ yawFresh' = TRUE
  /\ now' = now
  /\ UNCHANGED <<connection, retryAt, identityMatches>>

ObserveUnchanged ==
  /\ connection = "open"
  /\ yawFresh' = FALSE
  /\ now' = now
  /\ UNCHANGED <<connection, retryAt, lastSeq, identityMatches>>

Next == Tick \/ OpenFail \/ OpenSuccess \/ ClosedPoll \/ WaitingPoll
        \/ IdentityCheck \/ IdentityMismatch \/ ReadFailure \/ TornRead
        \/ ObserveChanging \/ ObserveUnchanged

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ WF_vars(IdentityMismatch) /\ WF_vars(Tick)
StateConstraint == now <= 4 /\ lastSeq <= 3

\* Closed with a retry deadline is the only closed form that suppresses syscalls,
\* and an open source never carries a retry deadline.
WaitingHasRetry == connection = "waiting" => retryAt /= NO_RETRY
OpenHasNoRetry == connection = "open" => retryAt = NO_RETRY
RetryBounded == retryAt /= NO_RETRY => retryAt <= now + 2
\* A fresh yaw is only produced from an open source with a changing sequence.
FreshYawNeedsOpenChangedRecord ==
  yawFresh => (connection = "open" /\ lastSeq /= 0)
\* A detected identity mismatch cannot remain open under identity-check fairness.
MismatchCloses == (connection = "open" /\ identityMatches = FALSE) ~> (connection /= "open")

====
