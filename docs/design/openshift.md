# Cincinnati in OpenShift #

OpenShift will make use of the [Cincinnati update scheme](cincinnati.md) to provide over-the-air updates to all clusters. Because Cincinnati is a generic scheme, OpenShift specifics will need to be defined. This document serves to document those specifics, which include: the OpenShift Graph Builder, OpenShift Policy Engine, update payload format, and client update protocol.

<figure align="center">
  <img src="figures/openshift-1.svg" alt="Quay and cincinnati-graph-data feed the OpenShift Graph Builder, which supplies the graph to Policy Engine. OpenShift clusters get the update graph from Policy Engine and release images from Quay." />
  <figcaption>Figure 1: An overview of the relationships between the Cincinnati components within OpenShift</figcaption>
</figure>

Graph Builder reads `release-manifests/release-metadata` from OpenShift release images in Quay. Each release becomes a node in the update graph, and its `previous` and `next` fields declare the initial update paths.

Graph Builder combines that release metadata with [cincinnati-graph-data](https://github.com/openshift/cincinnati-graph-data). The `channels/` directory defines which releases belong to each channel. The OpenShift Policy Engine receives the upstream graph, filters it for the requested [channel](#channels) and [architecture](#update-images-architecture), and serves the resulting graph to the client.

Rules in `blocked-edges/` either remove update paths from the graph or make them conditional by moving them from `edges` to `conditionalEdges`. Removing all applicable rules restores an existing path to `edges` as an unconditional update. [Graph-Data edge rules](https://github.com/openshift/cincinnati-graph-data#block-edges)

Shipped OpenShift releases remain in the upstream graph because their payload images are retained in Quay.io. Every shipped release should eventually have a path to a newer version.


## Key Decisions ##

* **Payloads declare transitions** - In order to ensure the integrity of updates, the declared transitions (a window into the overall DAG) should remain a part of the update payload. Coupling the declaration of valid transitions allows the client to validate that the update was intended for the currently running release. This also makes the future maintenance of a project easier if the DAG can be committed alongside the code. This coupling is the result of the fact that the DAG is really just an easy-to-parse declaration of the intention of the implementation.
* **Decouple payload delivery** - By decoupling the payload delivery mechanism from Cincinnati, it allows many different forms of payload and their delivery to be supported. The Cincinnati server is able to provide metadata about payloads in a uniform manner but leaves the retrieval up to each of the clients.
* **Graph Builder combines two sources** - Release images supply the releases and their declared transitions. Graph-Data supplies channel membership and edge policy.
* **Release signatures are published separately** - CVO uses trusted public keys to check the signature for the release image digest before downloading the payload.
* **Each graph API endpoint represents a single product** - All of the versions and channels in a graph are expected to refer to a related set of content, and all payloads can be assumed to be related.


## Update Process ##

The Cluster Version Operator (CVO) runs in every OpenShift cluster and manages OpenShift updates through the [`ClusterVersion`](https://pkg.go.dev/github.com/openshift/api/config/v1#ClusterVersion) resource. The spec configures the update channel, the upstream Policy Engine, and the desired release. The status reports update recommendations and progress.

CVO periodically fetches the update graph from the configured upstream and checks for outgoing paths from its installed release. It evaluates the risk rules for each conditional update against the cluster's state and records the recommendation in `status.conditionalUpdates`. The `status.availableUpdates` field lists recommended updates, including conditional updates that CVO recommends for this cluster. See the [Policy Engine OpenAPI spec](policy-engine-openapi.yaml) for the `conditionalEdges` format.

An administrator or external automation requests an update by setting `spec.desiredUpdate`, and CVO reconciles the cluster toward that release.

1. If the requested update specifies a version alone, CVO resolves it to a release image pull spec.
2. CVO checks the separately published signature for the release image digest before downloading the remote payload. By default, a failed check stops the update. A forced update can proceed after a failed check.
3. CVO creates a pod to pull the image and extract its manifests and metadata. It validates the extracted payload and checks update preconditions.
4. CVO applies the manifests in runlevel order and checks readiness before proceeding to the next runlevel. It records progress and completion in the `ClusterVersion` status.

See the [OpenShift update workflow](https://docs.redhat.com/en/documentation/red_hat_openshift/4.22/upgrade-update_process_workflow) for details.


## Channels ##

Each OpenShift cluster subscribes to a particular channel of updates. Channels may be used to vary the frequency of updates and the stability of those updates. For example, a release can appear in a fast channel before it is promoted to a stable channel.

Each channel lists the release versions approved for that channel. The Graph Builder annotates releases with their channel memberships. You can see this metadata in the [sample traversal output](cincinnati.md#example-1). The OpenShift Policy Engine keeps releases that match the requested channel and architecture. Among the upstream paths for the requested architecture, an update path is included in the channel graph if and only if both endpoint releases belong to that channel.

For a given upstream graph, clients requesting the same channel and architecture receive the same graph regardless of the supplied `version`.<sup>[1](#version-filtering)</sup> The returned graph can have multiple roots or leaves. The Cluster Version Operator uses outgoing edges from the current release to find immediate update options.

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

The Update Image is a container image consisting of a series of Kubernetes manifests describing the First-Level Operators (FLOs) and the Second-Level Operators (SLOs), the `release-metadata` file, and a manifest specific to OpenShift. In the future, this image may be expanded to include other assets.

The `release-metadata` file contains the _primary metadata_ required by Cincinnati: it is the source of truth for a release's version, and it flags whether the release belongs to a `multi`-architecture payload.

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

Graph Builder uses registry data and release metadata to determine each release image's architecture and decide whether to include it in the update graph.

```mermaid
flowchart TD
    payload["Release image reference"] --> manifest{"Manifest list?"}
    manifest -->|Yes| entries{"How many entries?"}
    manifest -->|No| image["Use the registry-derived architecture; Use the image's digest"]
    entries -->|One| single["Use the sole entry's platform architecture<br/>Use the sole entry's digest"]
    entries -->|More than one| multi["Use multi as the architecture<br/>Use the last entry's digest"]
    entries -->|None| skip["Skip image"]
    image --> extract["Look for metadata in the image identified by the digest"]
    single --> extract
    multi --> extract
    extract --> found{"Do the image layers contain<br/>release-manifests/release-metadata?"}
    found -->|No| skip
    found -->|Yes| shard{"Does release.openshift.io/architecture say multi<br/>and the registry-derived architecture above differ from multi?"}
    shard -->|Yes| skip
    shard -->|No| keep["Keep the release with its architecture"]
```

### Digest for a tag

For `quay.io/openshift-release-dev/ocp-release:<tag>`, read the `docker-content-digest` header or hash the manifest response body.

```console
$ curl -sIH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' 'https://quay.io/v2/openshift-release-dev/ocp-release/manifests/<tag>' | grep docker-content-digest

### quay.io/openshift-release-dev/ocp-release:4.15.5-s390x
$ curl -sIH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' 'https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-s390x' | grep docker-content-digest
docker-content-digest: sha256:0aa6dd862d7c6eec317c2ad70e578fc664d8d58da3e74558827e954bf75304a4
### or
$ curl -sH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' 'https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-s390x' | sha256sum
0aa6dd862d7c6eec317c2ad70e578fc664d8d58da3e74558827e954bf75304a4  -

### Either command works for a manifest list: quay.io/openshift-release-dev/ocp-release:4.15.5-multi
$ curl -sIH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' 'https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-multi' | grep docker-content-digest
docker-content-digest: sha256:f01a5526f5ca742399d7f24e415b552740a210f9394d454d249a90172bda7b63
$ curl -sH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' 'https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-multi' | sha256sum
f01a5526f5ca742399d7f24e415b552740a210f9394d454d249a90172bda7b63  -
```

### Manifest list

How to check if an image pull spec is a manifest list?

Given `quay.io/openshift-release-dev/ocp-release:<tag>` or `quay.io/openshift-release-dev/ocp-release@<digest>`, check the content-type header:

```console
$ curl -sIH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' 'https://quay.io/v2/openshift-release-dev/ocp-release/manifests/<tag|digest>' | grep content-type

### manifest
$ curl -sIH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-s390x | grep content-type
content-type: application/vnd.docker.distribution.manifest.v2+json

### manifest list
$ curl -sIH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-multi | grep content-type
content-type: application/vnd.docker.distribution.manifest.list.v2+json

### length of manifest list's entries
$ curl -sH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-multi | jq '.manifests|length'
4

### arch and digest of manifest list's entries
$ curl -sH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-multi | jq '.manifests[]| {platform_architecture: .platform.architecture,digest: .digest}'
{
  "platform_architecture": "amd64",
  "digest": "sha256:c07f82ae6a59893a4a3c5f2780fbe931382a737f23fe580fb3d2a07b7fd011f5"
}
{
  "platform_architecture": "ppc64le",
  "digest": "sha256:4a7c0f888b0a89157d7e9f48df55a361a9bfc009f63be560de79c24aa8acf8d0"
}
{
  "platform_architecture": "s390x",
  "digest": "sha256:f5365e8eda348e162bdadac46bbefdf419f5d50a07db8a5b1cfdf96ef50bf159"
}
{
  "platform_architecture": "arm64",
  "digest": "sha256:15a384b58264c3c8f938cb258cfffb9abc9561775db0d0585caeeaf41e79bd8e"
}
```

### The registry-derived architecture

```console
### architecture of the s390x shard of 4.15.5-multi
$ curl -sH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/sha256:f5365e8eda348e162bdadac46bbefdf419f5d50a07db8a5b1cfdf96ef50bf159 | jq -r .config.digest
sha256:4373aeaa2ca300e6c9760df4f0e1d004e5b3f7c3841aa7d3aef9d8d9892fd0a4
$ curl -sL https://quay.io/v2/openshift-release-dev/ocp-release/blobs/sha256:4373aeaa2ca300e6c9760df4f0e1d004e5b3f7c3841aa7d3aef9d8d9892fd0a4 | jq -r .architecture
s390x

### architecture of 4.15.5-s390x
$ curl -sH 'Accept: application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json' https://quay.io/v2/openshift-release-dev/ocp-release/manifests/4.15.5-s390x | jq -r .config.digest
  sha256:f248e9ed76c19e97844606ba3454e7335f1510230a8b8aafd663c9c869332aa0

$ curl -sL https://quay.io/v2/openshift-release-dev/ocp-release/blobs/sha256:f248e9ed76c19e97844606ba3454e7335f1510230a8b8aafd663c9c869332aa0 | jq -r .architecture
  s390x
```

### The architecture embedded in release-metadata

Even if [the registry derived architecture](#the-registry-derived-architecture) is `s390x`, it is actually the `s390x` shard for `multi` (the Graph Builder ignores such releases):

```console
$ shard_dir=$(mktemp -d) &&
  oc image extract quay.io/openshift-release-dev/ocp-release@sha256:f5365e8eda348e162bdadac46bbefdf419f5d50a07db8a5b1cfdf96ef50bf159 --path "/release-manifests/:${shard_dir}/" &&
  jq -r '.metadata."release.openshift.io/architecture"' "${shard_dir}/release-metadata"
multi
```

Extract `4.15.5-s390x` into a separate temporary directory. Graph Builder keeps this release because its release metadata lacks the `multi` marker.

```console
$ release_dir=$(mktemp -d) &&
  oc image extract quay.io/openshift-release-dev/ocp-release:4.15.5-s390x --path "/release-manifests/:${release_dir}/" &&
  jq -r '.metadata."release.openshift.io/architecture"' "${release_dir}/release-metadata"
null
```

[image-config-properties]: https://github.com/opencontainers/image-spec/blob/v1.0.1/config.md#properties
