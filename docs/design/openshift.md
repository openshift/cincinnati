# Cincinnati in OpenShift #

OpenShift will make use of the [Cincinnati update scheme](cincinnati.md) to provide over-the-air updates to all clusters. Because Cincinnati is a generic scheme, OpenShift specifics will need to be defined. This document serves to document those specifics, which include: the OpenShift Graph Builder, OpenShift Policy Engine, update payload format, and client update protocol.

<figure align="center">
  <img src="figures/openshift-1.svg" alt="Quay and cincinnati-graph-data feed the OpenShift Graph Builder, which supplies the graph to Policy Engine. OpenShift clusters get the update graph from Policy Engine and release images from Quay." />
  <figcaption>Figure 1: An overview of the relationships between the Cincinnati components within OpenShift</figcaption>
</figure>

Graph Builder reads `release-manifests/release-metadata` from OpenShift release images in Quay. Each release becomes a node in the update graph, and its `previous` and `next` fields declare the initial update paths.

Graph Builder combines that release metadata with [cincinnati-graph-data](https://github.com/openshift/cincinnati-graph-data). The `channels/` directory defines which releases belong to each channel. The OpenShift Policy Engine receives the upstream graph, filters it for the requested [channel](#channels) and [architecture](#update-images-architecture), and serves the resulting graph to the client.

Rules in `blocked-edges/` either remove update paths from the graph or make them conditional by moving them from `edges` to `conditionalEdges`. Removing all applicable rules restores an existing path to `edges` as an unconditional update. [Graph-Data edge rules](https://github.com/openshift/cincinnati-graph-data#block-edges)

Shipped OpenShift releases remain in the upstream graph because their payload images are retained in Quay.io. Every shipped release should eventually have a path to a newer version. [Cincinnati examples](cincinnati.md#examples)


## Key Decisions ##

* **Payloads declare transitions** - In order to ensure the integrity of updates, the declared transitions (a window into the overall DAG) should remain a part of the update payload. Coupling the declaration of valid transitions allows the client to validate that the update was intended for the currently running release. This also makes the future maintenance of a project easier if the DAG can be committed alongside the code. This coupling is the result of the fact that the DAG is really just an easy-to-parse declaration of the intention of the implementation.
* **Decouple payload delivery** - By decoupling the payload delivery mechanism from Cincinnati, it allows many different forms of payload and their delivery to be supported. The Cincinnati server is able to provide metadata about payloads in a uniform manner but leaves the retrieval up to each of the clients.
* **Graph Builder combines two sources** - Release images supply the releases and their declared transitions. Graph-Data supplies channel membership and edge policy.
* **Release signatures are published separately** - CVO uses trusted public keys to check the signature for the release image digest before downloading the payload.
* **Each graph API endpoint represents a single product** - All of the versions and channels in a graph are expected to refer to a related set of content, and all payloads can be assumed to be related.


## Update Process ##

The Cluster Version Operator (CVO) runs in every OpenShift cluster and manages OpenShift updates through the `ClusterVersion` resource. The spec configures the update channel, the upstream Policy Engine, and the desired release. The status reports update recommendations and progress.

CVO periodically fetches the update graph from the configured upstream and considers the outgoing paths from its installed release. It evaluates the risk rules for each conditional update against the cluster's state and records the recommendation in `status.conditionalUpdates`. The `status.availableUpdates` field lists recommended updates, including conditional updates that CVO recommends for this cluster. See the [Policy Engine OpenAPI spec](policy-engine-openapi.yaml) for the `conditionalEdges` format.

An administrator or external automation requests an update by setting `spec.desiredUpdate`, and CVO reconciles the cluster toward that release.

1. If the requested update specifies a version alone, CVO resolves it to a release image pull spec.
2. CVO checks the separately published signature for the release image digest before downloading the remote payload. By default, a failed check stops the update. A forced update can proceed after a failed check.
3. CVO creates a pod to pull the image and extract its manifests and metadata. It validates the extracted payload and checks update preconditions.
4. CVO applies the manifests in runlevel order and checks readiness before proceeding to the next runlevel. It records progress and completion in the `ClusterVersion` status.

See the [OpenShift update workflow](https://docs.redhat.com/en/documentation/openshift_container_platform/4.22/html/updating_clusters/understanding-openshift-updates-1) for details.


## Channels ##

Each OpenShift cluster subscribes to a particular channel of updates. Channels may be used to vary the frequency of updates and the stability of those updates. For example, a release can appear in a fast channel before it is promoted to a stable channel.

Each channel lists the release versions approved for that channel. The Graph Builder annotates releases with their channel memberships. You can see this metadata in the [sample traversal output](cincinnati.md#example-1). The OpenShift Policy Engine keeps releases that match the requested channel and architecture. Among the upstream paths for the requested architecture, an update path is included in the channel graph if and only if both endpoint releases belong to that channel.

For a given upstream graph, clients requesting the same channel and architecture receive the same graph regardless of the supplied `version`.<sup>[1](#version-filtering)</sup> The returned graph can have multiple roots or leaves. The Cluster Version Operator finds its current release in the response and follows its outgoing edges to identify immediate update options.

A release can be approved for one channel while approval for another channel is pending. In Figure 2, the red fill highlights a serious bug in `1.1.0`. Beta leaves `1.1.0` out and approves `1.1.1`, which fixes the bug. Red dots mark Alpha membership and blue dots mark Beta membership.

<figure align="center">
  <img src="figures/openshift-channel-membership.svg" alt="The upstream graph has paths from 1.0.0 through either 1.1.0 or 1.1.1 to 1.2.0. All four releases belong to Alpha. Beta excludes 1.1.0, which has a serious bug fixed in 1.1.1." />
  <figcaption>Figure 2. Alpha and Beta memberships in the upstream graph</figcaption>
</figure>

Before Beta approves `1.1.1`, the channel includes `1.0.0` and `1.2.0` with no update path between them. Approving `1.1.1` adds the release to the Beta graph along with its existing upstream edges to and from other Beta releases. In this example, those are the incoming edge from `1.0.0` and the outgoing edge to `1.2.0`.

<a name="version-filtering"><sup>1</sup></a> When a request supplies `version`, a graph containing that release and the releases reachable from it would suffice to show the cluster's update paths. A client looking only for its next update would need just that release and its immediate update targets. Both response shapes would require a change to the current implementation.

## Client API ##

The policy engine client API conforms to the [Cincinnati Graph API](cincinnati.md#graph-api). The Cluster Version Operator running within the cluster will periodically call this client API to determine whether or not an update is available. The format of this request and response is detailed below.


### Request ###

HTTP GET requests to `/graph` are used to fetch updates from the policy engine with the following URL parameters:

|   Key   | Optional | Description                                                                                                                                             |
|:-------:|:--------:|:--------------------------------------------------------------------------------------------------------------------------------------------------------|
| arch    | optional | [the architecture identifier][image-config-properties] for the currently installed cluster, or `multi` for payloads that support heterogeneous clusters |
| version | optional | the version number of the currently installed cluster                                                                                                   |
| channel | required | the name of the channel to which this cluster is subscribed                                                                                             |
|   id    | optional | the unique identifier (UUID v4) of the cluster                                                                                                          |

See [openapiv3.json](../../policy-engine/src/openapiv3.json) for the complete API specification.
Note that any parameters undefined in the above table are ignored and do not trigger errors in the response.
There is no way to express _allow/disable unknown query parameters_ in the OpenAPI specs [OpenAPI-Specification/issues/2511](https://github.com/OAI/OpenAPI-Specification/issues/2511) at the moment.

#### Example ####

An OpenShift cluster on the fast channel:

```
/graph?version=4.0.3&channel=fast&id=ceb3b0bb-c689-4db9-bb6a-0122237e33fd
```


### Response ###

The OpenShift Policy Engine returns a [Cincinnati update graph](cincinnati.md#response). CVO uses it to determine update recommendations for the installed release, as described in the [Update Process](#update-process).


## Update Format ##

### Update Payload ###

The Update Payloads served by Cincinnati to the Cluster Version Operator are formatted as a JSON document containing a reference to a container image. An example of this document is shown below:

```bash
$ curl -s 'https://api.openshift.com/api/upgrades_info/graph?channel=candidate-4.16' | jq '.nodes[0]'
{
  "version": "4.16.0-ec.0",
  "payload": "quay.io/openshift-release-dev/ocp-release@sha256:6bc8bf6309779c3fae09c2ad61d52948235da0960ded92951615603f235740e8",
  "metadata": {
    "io.openshift.upgrades.graph.release.channels": "candidate-4.16,candidate-4.17,candidate-4.18"
  }
}
```

The `payload` field references the Update Image which contains the actual update to be applied by the cluster.


## Update Image ##

The Update Image is a container image consisting of a series of Kubernetes manifests describing the First-Level Operators (FLOs) and the Second-Level Operators (SLOs), the `release-metadata` file which contains the _primary metadata_ and is required by Cincinnati, and a manifest specific to OpenShift. In the future, this image may be expanded to include other assets.
The OpenShift manifest describes the format of the Update Image.

```
# extract payloads from a release image
$ mkdir -p ./manifests ./release-manifests
$ oc image extract quay.io/openshift-release-dev/ocp-release:4.16.15-x86_64 --path /manifests/:./manifests/ --path /release-manifests/:./release-manifests/

# examples of FLO manifests
$ ls manifests | head -n 3
0000_00_cluster-version-operator_00_namespace.yaml
0000_00_cluster-version-operator_01_adminack_configmap.yaml
0000_00_cluster-version-operator_01_admingate_configmap.yaml

# examples of SLO manifests
$ ls release-manifests | head -n 3
0000_00_config-operator_00_namespace.yaml
0000_03_cloud-credential-operator_00_namespace.yaml
0000_03_cloud-credential-operator_01_crd.yaml

# release-metadata
$ cat release-manifests/release-metadata
{
  "kind": "cincinnati-metadata-v0",
  "version": "4.16.15",
  "previous": [
    "4.15.18",
    ...
    "4.16.9"
  ],
  "metadata": {
    "url": "https://access.redhat.com/errata/RHSA-2024:7174"
  }
}

# OpenShift manifest
$ cat release-manifests/image-references | head -n 10
{
  "kind": "ImageStream",
  "apiVersion": "image.openshift.io/v1",
  "metadata": {
    "name": "4.16.15",
    ...
  }
}
```

## Update Image's Architecture ##

The architecture of a release image is determined by the following algorithm:

- check if it is a manifest list of length > 1 by [media-types](https://github.com/openshift/docker-distribution/blob/main/docs/spec/manifest-v2-2.md#media-types).

  ```console
  ### manifest list quay.io/openshift-release-dev/ocp-release:4.15.5-multi
  $ curl -sIH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-multi | grep content-type
  content-type: application/vnd.docker.distribution.manifest.list.v2+json

  $ curl -sH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-multi | jq '.manifests|length'
  4

  ### manifest list for quay.io/openshift-release-dev/ocp-release:4.15.5-s390x ---> image manifest format
  $ curl -sIH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-s390x | grep content-type
  content-type: application/vnd.docker.distribution.manifest.v1+json

  $ curl -sH 'Accept: application/vnd.docker.distribution.manifest.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-s390x | jq -r .config.digest
  sha256:f248e9ed76c19e97844606ba3454e7335f1510230a8b8aafd663c9c869332aa0

  $ curl -sL https://quay.io/v2/openshift-release-dev/ocp-release/blobs/sha256:f248e9ed76c19e97844606ba3454e7335f1510230a8b8aafd663c9c869332aa0 | jq -r .architecture
  s390x
  ```

* If it is a manifest list of `length > 1`, then the architecture is `multi`. 

* If `length == 1` which is an very uncommon case in practice, it is counted as single-arch whose architecture can be calculated by the following command:

  ```console
  $ curl -sH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-multi | jq '.manifests[0].platform.architecture'
  ```

* If it is an image, its architecture is showed in its blob like `s390x` in the last twos commands above unless `release-manifests/release-metadata` [extracted from the release image](#update-image) indicates otherwise:

  ```console
  $ jq -r '.metadata."release.openshift.io/architecture"' release-manifests/release-metadata
  multi
  ```

  It is to rule out the noise from the multi's per-arch shards. E.g.,

  ```console
  ### get the digest for the ppc64le shard
  $ curl -sH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-multi | jq -r '.manifests[]|select(.platform.architecture=="ppc64le")|.digest'
  sha256:4a7c0f888b0a89157d7e9f48df55a361a9bfc009f63be560de79c24aa8acf8d0

  $ curl -sIH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/sha256:4a7c0f888b0a89157d7e9f48df55a361a9bfc009f63be560de79c24aa8acf8d0 | grep content-type
  content-type: application/vnd.docker.distribution.manifest.v2+json

  $ curl -sH 'Accept: application/vnd.docker.distribution.manifest.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/sha256:4a7c0f888b0a89157d7e9f48df55a361a9bfc009f63be560de79c24aa8acf8d0 | jq -r .config.digest
  sha256:ba2c81793c38caa70f19a1e4ac1a960043dfd326936875e51c1fbab5d54e0b89

  $ curl -sL https://quay.io/v2/openshift-release-dev/ocp-release/blobs/sha256:ba2c81793c38caa70f19a1e4ac1a960043dfd326936875e51c1fbab5d54e0b89 | jq -r .architecture
  ppc64le
  ```

  Even if the last three commands above show that it is an image for `ppc64le`, it is actually the `ppc64le` shard for `multi`:

  ```console
  $ mkdir -p ./release-manifests
  $ oc image extract quay.io/openshift-release-dev/ocp-release@sha256:4a7c0f888b0a89157d7e9f48df55a361a9bfc009f63be560de79c24aa8acf8d0 --path /release-manifests/:./release-manifests/
  $ jq -r '.metadata."release.openshift.io/architecture"' release-manifests/release-metadata
  multi
  ```

[image-config-properties]: https://github.com/opencontainers/image-spec/blob/v1.0.1/config.md#properties
