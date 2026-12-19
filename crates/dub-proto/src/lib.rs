//! Tonic ile üretilmiş gRPC sözleşmesi.

pub mod dub {
    tonic::include_proto!("dub.v1");
}

pub use dub::cluster_service_client::ClusterServiceClient;
pub use dub::cluster_service_server::{ClusterService, ClusterServiceServer};
