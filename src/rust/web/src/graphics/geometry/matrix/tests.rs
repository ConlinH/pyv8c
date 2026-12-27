use super::*;

#[test]
fn matrix_init_css_invert_rotate_and_serialize() {
    assert!(
        Matrix::from_init(MatrixInit {
            a: Some(2.0),
            m11: Some(3.0),
            m33: 1.0,
            m44: 1.0,
            ..Default::default()
        })
        .is_err()
    );
    let nan_same = Matrix::from_init(MatrixInit {
        a: Some(f64::NAN),
        m11: Some(f64::NAN),
        m33: 1.0,
        m44: 1.0,
        ..Default::default()
    })
    .unwrap();
    assert!(nan_same.m[0].is_nan());
    assert!(nan_same.to_css_string().is_err());

    let m = Matrix::from_css("translate(10px, 20px) scale(2)").unwrap();
    assert!(m.is_2d);
    assert_eq!(m.to_css_string().unwrap(), "matrix(2, 0, 0, 2, 10, 20)");
    assert!(Matrix::from_css("translate(10%)").is_err());

    let mut inv2d = Matrix::from_2d(2.0, 0.0, 0.0, 4.0, 10.0, 20.0);
    inv2d.invert_self();
    assert_eq!(inv2d.to_2d(), [0.5, 0.0, 0.0, 0.25, -5.0, -5.0]);

    let mut inv3d = Matrix::identity();
    inv3d.translate_self(1.0, 2.0, 3.0);
    inv3d.invert_self();
    assert!(!inv3d.is_2d);
    assert_eq!((inv3d.m[12], inv3d.m[13], inv3d.m[14]), (-1.0, -2.0, -3.0));

    let mut sing = Matrix::from_2d(0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    sing.invert_self();
    assert!(!sing.is_2d && sing.m[0].is_nan() && sing.m[15].is_nan());

    let mut r1 = Matrix::identity();
    r1.rotate_self(90.0, None, None);
    assert!(r1.is_2d && (r1.m[1] - 1.0).abs() < 1e-12);

    let mut r2 = Matrix::identity();
    r2.rotate_self(90.0, Some(0.0), None);
    assert!(!r2.is_2d && r2.m[5].abs() < 1e-12 && (r2.m[6] - 1.0).abs() < 1e-12);
}
