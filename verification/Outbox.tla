---- MODULE Outbox ----
EXTENDS Naturals, TLC, FiniteSets

Indices == 1..2
States == {"empty", "pending", "inflight", "accepted", "uncertain", "reconciled"}

VARIABLES state, receipt, durable

vars == <<state, receipt, durable>>

Init ==
  /\ state = [i \in Indices |-> "empty"]
  /\ receipt = [i \in Indices |-> FALSE]
  /\ durable = [i \in Indices |-> FALSE]

ResetAt(i) ==
  /\ state[i] \in {"accepted", "reconciled"}
  /\ state' = [state EXCEPT ![i] = "empty"]
  /\ receipt' = [receipt EXCEPT ![i] = FALSE]
  /\ durable' = [durable EXCEPT ![i] = FALSE]

QueueAt(i) ==
  /\ state[i] = "empty"
  /\ state' = [state EXCEPT ![i] = "pending"]
  /\ UNCHANGED <<receipt, durable>>

ClaimAt(i) ==
  /\ state[i] = "pending"
  /\ \A j \in Indices : state[j] \notin {"inflight", "uncertain"}
  /\ state' = [state EXCEPT ![i] = "inflight"]
  /\ durable' = [durable EXCEPT ![i] = TRUE]
  /\ UNCHANGED receipt

DeliverAcceptedAt(i) ==
  /\ state[i] = "inflight" /\ durable[i]
  /\ state' = [state EXCEPT ![i] = "accepted"]
  /\ receipt' = [receipt EXCEPT ![i] = TRUE]
  /\ UNCHANGED durable

DeliverUncertainAt(i) ==
  /\ state[i] = "inflight" /\ durable[i]
  /\ state' = [state EXCEPT ![i] = "uncertain"]
  /\ UNCHANGED <<receipt, durable>>

ReconcileAt(i) ==
  /\ state[i] = "uncertain"
  /\ state' = [state EXCEPT ![i] = "reconciled"]
  /\ receipt' = [receipt EXCEPT ![i] = TRUE]
  /\ UNCHANGED durable

RecoverAt(i) ==
  /\ state[i] = "inflight"
  /\ state' = [state EXCEPT ![i] = "uncertain"]
  /\ UNCHANGED <<receipt, durable>>

Reset == \E i \in Indices : ResetAt(i)
Queue == \E i \in Indices : QueueAt(i)
Claim == \E i \in Indices : ClaimAt(i)
DeliverAccepted == \E i \in Indices : DeliverAcceptedAt(i)
DeliverUncertain == \E i \in Indices : DeliverUncertainAt(i)
Reconcile == \E i \in Indices : ReconcileAt(i)
Recover == \E i \in Indices : RecoverAt(i)

Next == Reset \/ Queue \/ Claim \/ DeliverAccepted \/ DeliverUncertain \/ Reconcile \/ Recover

Spec == Init /\ [][Next]_vars
FairSpec == Spec /\ WF_vars(Claim)

HasUnresolved == \E i \in Indices : state[i] \in {"inflight", "uncertain"}
HasPending == \E i \in Indices : state[i] = "pending"
HealthyPending == HasPending /\ ~HasUnresolved

\* Accepted or reconciled entries always carry a receipt; unresolved entries never do.
ReceiptMatches ==
  \A i \in Indices :
    (state[i] \in {"accepted", "reconciled"}) <=> receipt[i]
\* At most one entry can be in flight or uncertain.
AtMostOneUnresolved ==
  Cardinality({i \in Indices : state[i] \in {"inflight", "uncertain"}}) <= 1
\* Delivery only happens after a durable in-flight claim.
UnresolvedDurable ==
  \A i \in Indices :
    state[i] \in {"inflight", "uncertain"} => durable[i]
\* An uncertain entry never retries delivery automatically.
UncertainOnlyReconciles ==
  [][\A i \in Indices :
      state[i] = "uncertain" => (state'[i] = "uncertain" \/ state'[i] = "reconciled")]_vars
\* Recovery converts an in-flight entry to uncertain.
RecoveryIsUncertain ==
  [][\A i \in Indices :
      (state[i] = "inflight" /\ state'[i] = "uncertain") => durable[i]]_vars
\* A healthy pending entry is eventually claimed under claim fairness.
PendingEventuallyClaimed == HealthyPending ~> ~HealthyPending

====
