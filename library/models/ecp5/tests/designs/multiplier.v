module top(input [39:0] in, output [71:0] out);
    wire clk = in[0], ce = in[1], rst = in[2];
    wire [17:0] a = in[20:3], b = in[38:21];
    wire signed [17:0] sa = a, sb = b;
    reg signed [17:0] ra = 0, rb = 0;
    reg signed [35:0] p = 0, pp = 0;
    reg [35:0] u = 0;
    always @(posedge clk) if (rst) begin ra <= 0; rb <= 0; p <= 0; end else if (ce) begin ra <= sa; rb <= sb; p <= ra * rb; pp <= p; end
    always @(posedge clk) u <= a * b;
    wire [35:0] mixed = in[39] ? pp : p;
    wire signed [35:0] now = sa * $signed({1'b0, b[16:0]});
    assign out = {mixed ^ now, u};
endmodule
